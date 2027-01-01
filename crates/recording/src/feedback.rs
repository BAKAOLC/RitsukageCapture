//! In-memory input tracks for editable capture. The recording thread stores
//! only enabled shortcut/click events and changes to the pointer, never frames.
use crate::{clock::MS, InputEffects, Options};
use ritsukage_input_core::{render_overlay, InputEvent, InputEventKind, InputOverlayOptions};

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct ReviewEffects {
    pub cursor: bool,
    pub click_radius: u16,
    pub input: InputEffects,
}

pub struct ReviewInput {
    pub fps: u32,
    pub defaults: ReviewEffects,
    pub keys: bool,
    pub mouse: bool,
    events: Vec<InputEvent>,
    resets: Vec<u64>,
    #[cfg(windows)]
    cursors: Vec<(u64, Option<ritsukage_input_core::CursorSnapshot>)>,
    source: (u32, u32),
    scale: (f32, f32),
}

impl ReviewInput {
    pub(super) fn new(
        options: &Options,
        source: (u32, u32),
        visible: (u32, u32),
        cursor: bool,
    ) -> Self {
        Self {
            fps: options.fps,
            mouse: options.record_input && options.show_clicks,
            keys: options.record_input && options.show_keys,
            defaults: ReviewEffects {
                cursor,
                click_radius: options.click_radius,
                input: options.input_effects,
            },
            events: vec![],
            resets: vec![],
            #[cfg(windows)]
            cursors: vec![],
            source,
            scale: (
                visible.0 as f32 / source.0 as f32,
                visible.1 as f32 / source.1 as f32,
            ),
        }
    }

    pub(super) fn reset(&mut self, at: u64) {
        self.resets.push(at / MS * MS);
    }

    pub(super) fn collect(
        &mut self,
        at: u64,
        enabled: u8,
        listener: &ritsukage_input_core::InputListener,
        desktop_origin: impl Fn() -> anyhow::Result<(i32, i32)>,
    ) -> bool {
        let mut clicked = false;
        let mut origin = None;
        while let Some(mut event) = listener.try_recv() {
            match event.kind {
                InputEventKind::KeyDown if enabled & 1 != 0 => {}
                InputEventKind::MouseButtonDown | InputEventKind::MouseWheel
                    if enabled & 2 != 0 =>
                {
                    let Some((x, y)) = *origin.get_or_insert_with(|| desktop_origin().ok()) else {
                        continue;
                    };
                    event.x -= x as f32;
                    event.y -= y as f32;
                    if !(0.0..self.source.0 as f32).contains(&event.x)
                        || !(0.0..self.source.1 as f32).contains(&event.y)
                    {
                        continue;
                    }
                    event.x *= self.scale.0;
                    event.y *= self.scale.1;
                    clicked = true;
                }
                _ => continue,
            }
            // Use the capture clock: pauses and the initial countdown are
            // excluded and the event starts at the displayed frame boundary.
            event.timestamp_ns = at / MS * MS;
            self.events.push(event);
        }
        clicked
    }

    #[cfg(windows)]
    pub(super) fn cursor(
        &mut self,
        at: u64,
        pointer: &mut ritsukage_input_core::Cursor,
        origin: (i32, i32),
        clicked: bool,
        resumed: bool,
    ) {
        if pointer.sample(clicked || !self.defaults.input.smooth_track) || resumed {
            let image = pointer.snapshot(origin, self.source);
            if image.is_some() || self.cursors.last().is_some_and(|(_, last)| last.is_some()) {
                self.cursors.push((at / MS, image));
            }
        }
    }

    pub fn active(&self, style: ReviewEffects) -> bool {
        #[cfg(windows)]
        if style.cursor && !self.cursors.is_empty() {
            return true;
        }
        !self.events.is_empty()
            && ((self.mouse && (style.input.mouse_buttons != 0 || style.input.show_wheel))
                || (self.keys && style.input.keyboard_categories != 0))
    }

    /// Paint the same source-sized image for the preview and every encoder.
    pub fn paint(&self, rgba: &mut [u8], size: (u32, u32), ms: u64, style: ReviewEffects) {
        let now = ms * MS;
        let last = self.events.partition_point(|e| e.timestamp_ns <= now);
        let cuts = self.resets.partition_point(|&t| t <= now);
        let epoch = self.resets[..cuts].last().copied().unwrap_or(0);
        let lifetime =
            (u64::from(style.input.keyboard_keep_seconds.clamp(1, 10)) * 1000).max(3500) * MS;
        let first = self.events[..last]
            .partition_point(|e| e.timestamp_ns < epoch.max(now.saturating_sub(lifetime)));
        if first != last {
            let _ = render_overlay(
                rgba,
                size.0,
                size.1,
                (0, 0),
                now,
                &self.events[first..last],
                InputOverlayOptions {
                    show_cursor: false,
                    show_clicks: self.mouse,
                    show_keys: self.keys,
                    click_radius: style.click_radius,
                    effects: style.input,
                },
            );
        }
        #[cfg(windows)]
        if style.cursor {
            let end = self.cursors.partition_point(|&(time, _)| time <= ms);
            if let Some((_, Some(cursor))) = self.cursors[..end].last() {
                cursor.paint(
                    rgba,
                    size,
                    self.scale,
                    f32::from(style.input.cursor_size.clamp(50, 200)) / 100.,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn editing_clicks_does_not_change_the_source_or_cross_pause_boundaries() {
        let mut track = ReviewInput::new(
            &Options {
                show_clicks: true,
                record_input: true,
                click_radius: 6,
                ..Default::default()
            },
            (40, 40),
            (40, 40),
            false,
        );
        track.events.push(InputEvent {
            kind: InputEventKind::MouseButtonDown,
            x: 20.,
            y: 20.,
            key_code: Some(2),
            timestamp_ns: 100 * MS,
        });
        track.resets.push(300 * MS);
        let mut style = track.defaults;
        let render = |ms, style| {
            let mut pixels = vec![0; 40 * 40 * 4];
            track.paint(&mut pixels, (40, 40), ms, style);
            pixels.iter().any(|&v| v != 0)
        };
        assert!(!render(99, style));
        assert!(render(100, style));
        assert!(!render(300, style));
        style.input.mouse_buttons &= !2;
        assert!(!render(100, style));
    }
}
