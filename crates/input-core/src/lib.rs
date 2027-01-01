use ritsukage_locale::tr;
#[cfg(windows)]
mod cursor;
mod keys;
mod listener;
#[cfg(windows)]
pub use cursor::{Cursor, CursorSnapshot};
pub use listener::InputListener;

use image::{Pixel, Rgba};
use serde::{Deserialize, Serialize};
#[cfg(not(windows))]
use std::sync::OnceLock;
use std::time::Duration;
use thiserror::Error;

#[cfg(windows)]
mod windows_listener;
#[cfg(windows)]
pub use windows_listener::monotonic_timestamp_ns;
#[cfg(windows)]
pub type WindowsInputListener = InputListener;
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InputEventKind {
    MouseMove,
    MouseButtonDown,
    MouseButtonUp,
    KeyDown,
    KeyUp,
    MouseWheel,
}
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct InputEvent {
    pub kind: InputEventKind,
    pub x: f32,
    pub y: f32,
    pub key_code: Option<u32>,
    pub timestamp_ns: u64,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub struct InputEffects {
    pub cursor_size: u16,
    pub mouse_buttons: u8,
    pub show_wheel: bool,
    #[serde(rename = "AnimationSpeed", with = "animation_speed")]
    pub click_speed_percent: u16,
    pub keyboard_categories: u8,
    pub keyboard_keep_seconds: u8,
    pub keyboard_max_history: u8,
    pub keyboard_max_characters: u8,
    pub keyboard_font_size: u8,
    pub keyboard_position: u8,
    pub keyboard_text_color: u32,
    pub keyboard_background: u32,
    pub mouse_color: u32,
    pub smooth_track: bool,
    pub simplify_mouse_animation: bool,
}

impl Default for InputEffects {
    fn default() -> Self {
        Self {
            cursor_size: 100,
            mouse_buttons: 7,
            show_wheel: true,
            click_speed_percent: 100,
            keyboard_categories: 15,
            keyboard_keep_seconds: 2,
            keyboard_max_history: 5,
            keyboard_max_characters: 5,
            keyboard_font_size: 22,
            keyboard_position: 2,
            keyboard_text_color: 0xffff_ffff,
            keyboard_background: 0xc800_0000,
            mouse_color: 0xff33_88ff,
            smooth_track: false,
            simplify_mouse_animation: true,
        }
    }
}

mod animation_speed {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(speed: &u16, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_f64(f64::from(*speed) / 100.)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(reader: D) -> Result<u16, D::Error> {
        Ok((f64::deserialize(reader)? * 100.).round().clamp(20., 180.) as u16)
    }
}

impl InputEffects {
    fn click_age(self, elapsed_ns: u64) -> u64 {
        elapsed_ns.saturating_mul(u64::from(self.click_speed_percent.clamp(20, 180))) / 100
    }
    fn key_lifetime(self) -> u64 {
        u64::from(self.keyboard_keep_seconds.clamp(1, 10)) * 1_000_000_000
    }
}

fn rgba_color(argb: u32) -> [u8; 4] {
    let [a, r, g, b] = argb.to_be_bytes();
    [r, g, b, a]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct InputOverlayOptions {
    pub show_cursor: bool,
    pub show_clicks: bool,
    pub show_keys: bool,
    pub click_radius: u16,
    #[serde(default)]
    pub effects: InputEffects,
}
#[derive(Debug, Error)]
pub enum InputError {
    #[error("{}: {}", tr!(input_monitoring_unavailable), .0)]
    Unavailable(String),
    #[error("{}", tr!(input_timestamps_out_of_order))]
    TimestampRegression,
}
pub struct InputRecorder {
    events: Vec<InputEvent>,
    last_timestamp: Option<u64>,
}

impl Default for InputRecorder {
    fn default() -> Self {
        Self::new()
    }
}
impl InputRecorder {
    pub fn new() -> Self {
        Self {
            events: Vec::new(),
            last_timestamp: None,
        }
    }
    pub fn push(&mut self, event: InputEvent) -> Result<(), InputError> {
        if let Some(last) = self.last_timestamp {
            if event.timestamp_ns < last {
                return Err(InputError::TimestampRegression);
            }
        }
        self.last_timestamp = Some(event.timestamp_ns);
        self.events.push(event);
        Ok(())
    }
    pub fn events(&self) -> &[InputEvent] {
        &self.events
    }
    pub fn retain_tracks(&mut self, keyboard: bool, mouse: bool) {
        self.events.retain(|e| match e.kind {
            InputEventKind::KeyDown | InputEventKind::KeyUp => keyboard,
            _ => mouse,
        });
    }
    pub fn retain_recent(&mut self, now_ns: u64, max_events: usize) {
        let cutoff = now_ns.saturating_sub(1_000_000_000);
        let first_recent = self
            .events
            .iter()
            .position(|event| event.timestamp_ns >= cutoff)
            .unwrap_or(self.events.len());
        if first_recent > 0 {
            self.events.drain(..first_recent);
        }
        if self.events.len() > max_events {
            let remove = self.events.len() - max_events;
            self.events.drain(..remove);
        }
    }
    /// Return true when an overlay expired or a click is still animating.
    /// Static key badges can reuse the last composed frame between changes.
    pub fn advance_overlay(&mut self, now: u64, effects: InputEffects) -> bool {
        let before = self.events.len();
        let mut animate = false;
        self.events.retain(|event| {
            let age = now.saturating_sub(event.timestamp_ns);
            match event.kind {
                InputEventKind::KeyDown => age < effects.key_lifetime(),
                InputEventKind::MouseButtonDown | InputEventKind::MouseWheel
                    if effects.click_age(age) < CLICK_DURATION_NS =>
                {
                    animate = true;
                    true
                }
                _ => false,
            }
        });
        // 10 entries of up to 50 joined shortcut symbols, plus click feedback.
        if self.events.len() > 512 {
            self.events.drain(..self.events.len() - 512);
        }
        animate || self.events.len() != before
    }
    pub fn duration(&self) -> Duration {
        self.events
            .last()
            .zip(self.events.first())
            .map(|(a, b)| Duration::from_nanos(a.timestamp_ns.saturating_sub(b.timestamp_ns)))
            .unwrap_or_default()
    }
}

/// Draws the recent mouse click and keyboard activity into an RGBA frame.
/// Coordinates are physical virtual-desktop coordinates. `origin` translates
/// them into the captured region without allocating a second frame buffer.
pub fn render_overlay(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    origin: (i32, i32),
    now_ns: u64,
    events: &[InputEvent],
    options: InputOverlayOptions,
) -> Result<(), InputError> {
    render_overlay_scaled(
        rgba, width, height, origin, now_ns, events, options, 1.0, 1.0,
    )
}

pub fn render_overlay_scaled(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    origin: (i32, i32),
    now_ns: u64,
    events: &[InputEvent],
    options: InputOverlayOptions,
    scale_x: f32,
    scale_y: f32,
) -> Result<(), InputError> {
    let expected = width as usize * height as usize * 4;
    if rgba.len() != expected {
        return Err(InputError::Unavailable(
            tr!(input_overlay_size_mismatch).into(),
        ));
    }
    let radius = i32::from(options.click_radius.clamp(2, 512));
    let effects = options.effects;
    if options.show_clicks {
        let mut seen = 0;
        for event in events.iter().rev() {
            let age = effects.click_age(now_ns.saturating_sub(event.timestamp_ns));
            if age >= CLICK_DURATION_NS {
                break;
            }
            if !matches!(
                event.kind,
                InputEventKind::MouseButtonDown | InputEventKind::MouseWheel
            ) {
                continue;
            }
            let button = event.key_code.unwrap_or(1);
            let wheel = event.kind == InputEventKind::MouseWheel;
            if (wheel && !effects.show_wheel)
                || (!wheel && u32::from(effects.mouse_buttons) & button == 0)
            {
                continue;
            }
            if effects.simplify_mouse_animation && seen & button != 0 {
                continue;
            }
            seen |= button;
            let fade = age.saturating_sub(100_000_000) as f32 / 600_000_000.;
            let mut color = rgba_color(effects.mouse_color);
            color[3] = (f32::from(color[3]) * (220. / 255.) * (1. - fade)) as u8;
            let x = ((event.x - origin.0 as f32) * scale_x).round() as i32;
            let y = ((event.y - origin.1 as f32) * scale_y).round() as i32;
            if wheel {
                let (dx, dy) = match button {
                    8 => (0, -1),
                    16 => (0, 1),
                    32 => (-1, 0),
                    _ => (1, 0),
                };
                let reach = radius.clamp(6, 40);
                let offset = (reach as f32 * fade).round() as i32;
                for step in 0..reach {
                    let shaft = step <= reach / 2;
                    for side in -1..=1 {
                        if side != 0 && !shaft {
                            continue;
                        }
                        for thickness in -1..=1 {
                            let along = reach + offset - step;
                            let across = step * side + thickness;
                            let px = x + along * dx + across * dy;
                            let py = y + along * dy + across * dx;
                            if (0..width as i32).contains(&px) && (0..height as i32).contains(&py) {
                                let index = ((py as u32 * width + px as u32) * 4) as usize;
                                Rgba::from_slice_mut(&mut rgba[index..index + 4])
                                    .blend(&Rgba(color));
                            }
                        }
                    }
                }
                continue;
            }
            draw_ring(
                rgba,
                width,
                height,
                x,
                y,
                radius + (radius as f32 * fade * 0.35) as i32,
                color,
            );
        }
    }
    if options.show_keys {
        keys::draw(rgba, width, height, now_ns, events, effects);
    }
    Ok(())
}

#[cfg(not(windows))]
pub fn monotonic_timestamp_ns() -> u64 {
    static START: OnceLock<std::time::Instant> = OnceLock::new();
    START
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_nanos() as u64
}

const CLICK_DURATION_NS: u64 = 700_000_000;

fn draw_ring(
    rgba: &mut [u8],
    width: u32,
    height: u32,
    cx: i32,
    cy: i32,
    radius: i32,
    color: [u8; 4],
) {
    let inner = (radius - 2).max(0).pow(2);
    let outer = (radius + 2).pow(2);
    for y in (cy - radius - 2).max(0)..=(cy + radius + 2).min(height as i32 - 1) {
        for x in (cx - radius - 2).max(0)..=(cx + radius + 2).min(width as i32 - 1) {
            let distance = (x - cx).pow(2) + (y - cy).pow(2);
            if distance < inner || distance > outer {
                continue;
            }
            let index = ((y as u32 * width + x as u32) * 4) as usize;
            Rgba::from_slice_mut(&mut rgba[index..index + 4]).blend(&Rgba(color));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_draws_recent_click_without_changing_buffer_size() {
        let mut pixels = vec![0; 32 * 24 * 4];
        let events = [InputEvent {
            kind: InputEventKind::MouseButtonDown,
            x: 16.0,
            y: 12.0,
            key_code: None,
            timestamp_ns: 900_000_000,
        }];
        render_overlay(
            &mut pixels,
            32,
            24,
            (0, 0),
            1_000_000_000,
            &events,
            InputOverlayOptions {
                show_cursor: false,
                show_clicks: true,
                show_keys: false,
                click_radius: 4,
                effects: InputEffects::default(),
            },
        )
        .unwrap();
        assert_eq!(pixels.len(), 32 * 24 * 4);
        assert!(pixels
            .chunks_exact(4)
            .any(|pixel| pixel == [51, 136, 255, 220]));
    }

    #[test]
    fn recorder_discards_old_events() {
        let mut recorder = InputRecorder::new();
        recorder
            .push(InputEvent {
                kind: InputEventKind::MouseMove,
                x: 0.0,
                y: 0.0,
                key_code: None,
                timestamp_ns: 1,
            })
            .unwrap();
        recorder
            .push(InputEvent {
                kind: InputEventKind::MouseMove,
                x: 1.0,
                y: 1.0,
                key_code: None,
                timestamp_ns: 2_000_000_000,
            })
            .unwrap();
        recorder.retain_recent(2_000_000_000, 10);
        assert_eq!(recorder.events().len(), 1);
    }
}
