use egui::{ColorImage, Context, TextureHandle, TextureOptions};
use image::{codecs, AnimationDecoder, Frames, ImageResult};
use std::{
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, SyncSender, TryRecvError},
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Preview {
    path: Option<PathBuf>,
    texture: Option<TextureHandle>,
    playback: Option<Playback>,
    failed: bool,
}

struct Playback {
    frames: Receiver<ImageResult<(ColorImage, Duration)>>,
    request: SyncSender<Duration>,
    next: Instant,
}

fn frames(path: &Path) -> ImageResult<Frames<'static>> {
    let reader = BufReader::new(File::open(path)?);
    Ok(match path.extension() {
        Some(ext) if ext.eq_ignore_ascii_case("gif") => {
            codecs::gif::GifDecoder::new(reader)?.into_frames()
        }
        Some(ext) if ext.eq_ignore_ascii_case("webp") => {
            codecs::webp::WebPDecoder::new(reader)?.into_frames()
        }
        Some(ext) if ext.eq_ignore_ascii_case("png") => {
            match ritsukage_image_codecs::HdrPngDecoder::try_new(reader)? {
                Some(decoder) => decoder.into_frames(),
                None => codecs::png::PngDecoder::new(BufReader::new(File::open(path)?))?
                    .apng()?
                    .into_frames(),
            }
        }
        _ => codecs::png::PngDecoder::new(reader)?.apng()?.into_frames(),
    })
}

impl Playback {
    // Decode only while the preview is visible. A closed viewport must not keep a
    // decoder or a full recording in memory. Only one thumbnail waits ahead.
    fn start(path: PathBuf, ctx: Context) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        let (request, requests) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            let mut decoder = None;
            let mut idle = Duration::ZERO;
            while let Ok(delay) = requests.recv_timeout(idle + Duration::from_secs(2)) {
                // The next frame can be prefetched well before the current
                // frame's display time elapses on recordings with long holds.
                idle = delay;
                let next = decoder
                    .as_mut()
                    .and_then(Iterator::next)
                    .unwrap_or_else(|| {
                        decoder = match frames(&path) {
                            Ok(frames) => Some(frames),
                            Err(error) => return Err(error),
                        };
                        decoder.as_mut().unwrap().next().unwrap_or_else(|| {
                            Err(image::ImageError::IoError(std::io::Error::other(tr!(
                                no_frames_to_preview
                            ))))
                        })
                    });
                let thumbnail = next.map(|frame| {
                    let delay = Duration::from(frame.delay()).max(Duration::from_millis(16));
                    let buffer = frame.buffer();
                    let scale = (360.0 / buffer.width() as f32)
                        .min(260.0 / buffer.height() as f32)
                        .min(1.0);
                    let width = ((buffer.width() as f32 * scale).round() as u32).max(1);
                    let height = ((buffer.height() as f32 * scale).round() as u32).max(1);
                    let pixels = image::imageops::resize(
                        buffer,
                        width,
                        height,
                        image::imageops::FilterType::Nearest,
                    );
                    (
                        ColorImage::from_rgba_unmultiplied(
                            [width as usize, height as usize],
                            &pixels,
                        ),
                        delay,
                    )
                });
                if tx.send(thumbnail).is_err() {
                    break;
                }
                ctx.request_repaint_of(egui::ViewportId::ROOT);
            }
        });
        let _ = request.send(Duration::ZERO);
        Self {
            frames: rx,
            request,
            next: Instant::now(),
        }
    }
}

impl Preview {
    pub(super) fn frame(
        &mut self,
        ctx: &Context,
        path: &Path,
        playing: bool,
    ) -> Result<Option<&TextureHandle>, String> {
        if self.path.as_deref() != Some(path) {
            *self = Self {
                path: Some(path.to_owned()),
                ..Default::default()
            };
        }
        if self.failed {
            return Ok(None);
        }
        if !playing && self.texture.is_some() {
            self.playback = None;
            return Ok(self.texture.as_ref());
        }
        let playback = self
            .playback
            .get_or_insert_with(|| Playback::start(path.to_owned(), ctx.clone()));
        let now = Instant::now();
        if now < playback.next {
            ctx.request_repaint_after(playback.next - now);
        } else {
            match playback.frames.try_recv() {
                Ok(Ok((image, delay))) => {
                    if let Some(texture) = self.texture.as_mut() {
                        texture.set(image, TextureOptions::LINEAR);
                    } else {
                        self.texture =
                            Some(ctx.load_texture("quick-preview", image, TextureOptions::LINEAR));
                    }
                    playback.next = now + delay;
                    if playing {
                        let _ = playback.request.try_send(delay);
                        ctx.request_repaint_after(delay);
                    } else {
                        self.playback = None;
                    }
                }
                Ok(Err(error)) => {
                    self.playback = None;
                    self.failed = true;
                    return Err(tr!(recorder_animation_preview_failed, error));
                }
                Err(TryRecvError::Disconnected) => {
                    self.playback = None;
                    ctx.request_repaint();
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        Ok(self.texture.as_ref())
    }
}
