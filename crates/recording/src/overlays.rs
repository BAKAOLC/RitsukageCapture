//! Live overlays use the same ordered layers for SDR pixels and HDR textures.
//! Editable recordings keep input events out of the encoded image.
use crate::{annotation, camera, control::InputSource, Options, ReviewInput, Scale, Shared};
use anyhow::Result;
#[cfg(windows)]
use ritsukage_input_core::InputEventKind;
use ritsukage_input_core::{InputListener, InputOverlayOptions, InputRecorder};

pub(super) struct Overlays {
    camera: Option<camera::Session>,
    camera_options: camera::CameraOptions,
    switched_camera: bool,
    annotations: annotation::Layer,
    listener: Option<InputListener>,
    input: InputRecorder,
    style: InputOverlayOptions,
    tracks: u8,
    now: u64,
    resume_at: u64,
    review: Option<ReviewInput>,
    #[cfg(windows)]
    cursor: Option<(ritsukage_input_core::Cursor, (i32, i32))>,
    ratio: (f32, f32),
}

impl Overlays {
    pub fn new(options: &Options, source: InputSource, size: (u32, u32), scale: &Scale) -> Self {
        // macOS mouse coordinates are desktop points, while frame pixels
        // can be at Retina density. File-backed sources use their own pixels.
        #[cfg(target_os = "macos")]
        let size = source.desktop_size.unwrap_or(size);
        let visible = (scale.visible.width, scale.visible.height);
        let review = source.review.then(|| {
            ReviewInput::new(
                options,
                size,
                visible,
                #[cfg(windows)]
                source.cursor.is_some(),
                #[cfg(not(windows))]
                false,
            )
        });
        Self {
            camera: None,
            camera_options: options.camera.clone(),
            switched_camera: false,
            annotations: annotation::Layer::default(),
            listener: None,
            input: InputRecorder::new(),
            style: InputOverlayOptions {
                show_cursor: false,
                show_clicks: options.record_input && options.show_clicks,
                show_keys: options.record_input && options.show_keys,
                click_radius: options.click_radius,
                effects: options.input_effects,
            },
            tracks: 0,
            now: 0,
            resume_at: 0,
            review,
            #[cfg(windows)]
            cursor: source.cursor,
            ratio: (
                visible.0 as f32 / size.0 as f32,
                visible.1 as f32 / size.1 as f32,
            ),
        }
    }

    fn camera_failed(&mut self, shared: &Shared, error: anyhow::Error) {
        self.camera = None;
        self.camera_options.enabled = false;
        shared.camera_failed(error);
    }

    fn reconfigure(&mut self, shared: &Shared) {
        if let Err(error) = camera::Session::reconfigure(&mut self.camera, &self.camera_options) {
            self.camera_failed(shared, error);
        }
    }

    pub fn prepare(&mut self, shared: &Shared, at: u64) -> Result<()> {
        if let Some(options) = shared.camera_change() {
            self.camera_options = options;
            self.switched_camera = true;
        }
        if self.switched_camera {
            self.reconfigure(shared);
        } else {
            self.camera = camera::Session::open(&self.camera_options)?;
        }
        self.resume_at = at;
        #[cfg(windows)]
        if let Some((cursor, _)) = &mut self.cursor {
            cursor.reset();
        }
        if self.style.show_clicks || self.style.show_keys {
            match InputListener::prepare(self.style.show_clicks, self.style.show_keys) {
                Ok(listener) => self.listener = Some(listener),
                Err(error) => {
                    #[cfg(windows)]
                    if let Some(track) = &mut self.review {
                        if at == 0 {
                            track.keys = false;
                            track.mouse = false;
                        }
                        return Ok(());
                    }
                    return Err(error.into());
                }
            }
        }
        Ok(())
    }

    pub fn set_tracks(&mut self, enabled: u8) {
        self.tracks = enabled;
        if let Some(listener) = &self.listener {
            listener.set_enabled(enabled & 2 != 0, enabled & 1 != 0);
        }
    }

    pub fn pause(&mut self) {
        self.listener = None;
        self.camera = None;
        self.input.retain_tracks(false, false);
    }

    pub fn advance(
        &mut self,
        shared: &Shared,
        scale: &Scale,
        at: u64,
        origin: impl Fn() -> Result<(i32, i32)>,
    ) -> Result<bool> {
        let mut dirty = self.annotations.refresh(&shared.annotation, scale);
        if let Some(options) = shared.camera_change() {
            self.camera_options = options;
            self.switched_camera = true;
            self.reconfigure(shared);
            dirty = true;
        }
        dirty |= self
            .camera
            .as_ref()
            .is_some_and(camera::Session::needs_render);
        let enabled = shared.input_tracks();
        let switched = enabled != self.tracks;
        if switched {
            self.set_tracks(enabled);
        }
        if let Some(review) = &mut self.review {
            if (at == self.resume_at && at > 0) || switched {
                review.reset(at);
            }
            let clicked = self
                .listener
                .as_ref()
                .is_some_and(|listener| review.collect(at, enabled, listener, origin));
            #[cfg(windows)]
            if let Some((cursor, origin)) = &mut self.cursor {
                review.cursor(at, cursor, *origin, clicked, at == self.resume_at);
            }
            #[cfg(not(windows))]
            let _ = clicked;
        } else if let Some(listener) = &self.listener {
            self.now = ritsukage_input_core::monotonic_timestamp_ns();
            let count = listener.drain(&mut self.input)?;
            #[cfg(windows)]
            if let Some((cursor, _)) = &mut self.cursor {
                let clicked = enabled & 2 != 0
                    && self
                        .input
                        .events()
                        .iter()
                        .rev()
                        .take(count)
                        .any(|event| event.kind == InputEventKind::MouseButtonDown);
                dirty |= cursor.sample(clicked);
            }
            if switched {
                self.input.retain_tracks(enabled & 1 != 0, enabled & 2 != 0);
            }
            dirty |= switched || count != 0;
            dirty |= self.input.advance_overlay(self.now, self.style.effects);
        }
        Ok(dirty)
    }

    pub fn is_empty(&self) -> bool {
        self.camera.is_none() && self.annotations.is_empty() && self.input.events().is_empty()
    }

    pub fn paints_input(&self) -> bool {
        self.review.is_none() && self.listener.is_some()
    }

    pub fn redraw_on_resume(&self) -> bool {
        self.switched_camera || self.camera.is_some() || self.paints_input()
    }

    pub fn composite(
        &mut self,
        pixels: &mut Vec<u8>,
        scale: &Scale,
        shared: &Shared,
        origin: impl FnOnce() -> Result<(i32, i32)>,
        restore: impl FnOnce(&mut Vec<u8>) -> Result<()>,
    ) -> Result<()> {
        let geometry = scale.output;
        if let Some(session) = &self.camera {
            if let Err(error) = session.composite(pixels, geometry.width, geometry.height) {
                if !self.switched_camera {
                    return Err(error);
                }
                self.camera_failed(shared, error);
                restore(pixels)?;
            }
        }
        if !self.input.events().is_empty() {
            ritsukage_input_core::render_overlay_scaled(
                pixels,
                geometry.width,
                geometry.height,
                origin()?,
                self.now,
                self.input.events(),
                self.style,
                self.ratio.0,
                self.ratio.1,
            )?;
        }
        self.annotations.composite(pixels);
        Ok(())
    }

    #[cfg(windows)]
    pub fn paints_cursor(&self) -> bool {
        self.review.is_none() && self.cursor.is_some()
    }

    pub fn with_cursor<T>(
        &mut self,
        pixels: &mut Vec<u8>,
        size: (u32, u32),
        restore: bool,
        write: impl FnOnce(&mut Vec<u8>) -> T,
    ) -> T {
        #[cfg(not(windows))]
        let _ = (size, restore);
        #[cfg(windows)]
        if let (None, Some((cursor, origin))) = (&self.review, &mut self.cursor) {
            return cursor.paint(pixels, size, *origin, self.ratio, restore, write);
        }
        write(pixels)
    }

    pub fn finish(self, shared: &Shared) {
        if self.review.is_some() {
            *shared.review_input.lock().unwrap() = self.review;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};
    use ritsukage_frame_core::{FrameGeometry, PixelFormat};
    use ritsukage_input_core::{InputEvent, InputEventKind};

    #[test]
    fn desktop_points_map_to_transparent_video_layer_below_annotations() {
        let scale = Scale::new(
            FrameGeometry {
                width: 80,
                height: 80,
                format: PixelFormat::Rgba8,
            },
            1,
            true,
        )
        .unwrap();
        let options = Options {
            record_input: true,
            show_clicks: true,
            click_radius: 6,
            ..Default::default()
        };
        let shared = Shared::default();
        let mut layers = Overlays::new(&options, InputSource::default(), (40, 40), &scale);
        let mut ink = RgbaImage::new(80, 80);
        ink.put_pixel(26, 20, Rgba([241, 80, 10, 255]));
        shared.annotation.replace(Some(ink));
        let origin = || Ok((-100, 50));
        assert!(layers.advance(&shared, &scale, 0, origin).unwrap());
        assert!(!layers.advance(&shared, &scale, 0, origin).unwrap());
        layers
            .input
            .push(InputEvent {
                kind: InputEventKind::MouseButtonDown,
                x: -90.,
                y: 60.,
                key_code: Some(1),
                timestamp_ns: 0,
            })
            .unwrap();
        let mut rgba = vec![0; 80 * 80 * 4];
        layers
            .composite(&mut rgba, &scale, &shared, origin, |_| unreachable!())
            .unwrap();
        let layer = RgbaImage::from_raw(80, 80, rgba).unwrap();
        assert_eq!(layer[(26, 20)].0, [241, 80, 10, 255]);
        assert!(layer[(14, 20)][2] > 200);
        assert!((1..255).contains(&layer[(14, 20)][3]));
        assert_eq!(layer[(20, 20)][3], 0);
    }
}
