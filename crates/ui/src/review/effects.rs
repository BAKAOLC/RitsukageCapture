use super::{Clip, ReviewEffects, ReviewInput};
use image::{Pixel, Rgba, RgbaImage};

#[derive(Copy, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default, rename_all = "PascalCase")]
pub(crate) struct Progress {
    pub enabled: bool,
    pub bar: bool,
    pub font_size: u8,
    pub text_foreground: u32,
    pub text_background: u32,
    pub bar_foreground: u32,
    pub bar_background: u32,
}

impl Default for Progress {
    fn default() -> Self {
        Self {
            enabled: false,
            bar: false,
            font_size: 16,
            text_foreground: 0xffff_ffff,
            text_background: 0x8000_0000,
            bar_foreground: 0xff00_7aff,
            bar_background: 0xffc8_c8c8,
        }
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
pub(super) struct Effects {
    pub style: ReviewEffects,
    pub progress: Progress,
    pub range: Option<(u64, u64, u8)>,
}

impl Effects {
    pub fn update(&mut self, clip: &Clip) {
        self.range = self
            .progress
            .enabled
            .then_some((clip.start_ms, clip.end_ms, clip.speed));
    }

    pub fn active(&self, input: &ReviewInput) -> bool {
        self.progress.enabled || input.active(self.style)
    }
}

#[derive(Default)]
pub(super) struct Painter {
    // The elapsed label changes at most once per second of output.
    badge: Option<(Progress, u64, u64, RgbaImage)>,
}

fn rgba(value: u32) -> [u8; 4] {
    let [a, r, g, b] = value.to_be_bytes();
    [r, g, b, a]
}

fn time(s: u64) -> String {
    if s < 3600 {
        format!("{:02}:{:02}", s / 60, s % 60)
    } else {
        format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    }
}

impl Painter {
    pub fn draw(
        &mut self,
        input: &ReviewInput,
        style: Effects,
        pixels: &mut [u8],
        size: (u32, u32),
        ms: u64,
    ) {
        input.paint(pixels, size, ms, style.style);
        let Some((start, end, speed)) = style.range else {
            return;
        };
        let (width, height) = size;
        let progress = style.progress;
        let seconds = |t: u64| t * 10 / (u64::from(speed) * 1000);
        let elapsed = ms.clamp(start, end) - start;
        let total = end - start;
        let font = progress.font_size.clamp(12, 48);
        if progress.bar {
            let filled = (elapsed * u64::from(width) / total) as usize;
            let h = height.min(u32::from((font / 2).min(20)));
            let background = Rgba(rgba(progress.bar_background));
            let foreground = Rgba(rgba(progress.bar_foreground));
            for row in pixels
                .rchunks_exact_mut(width as usize * 4)
                .take(h as usize)
            {
                for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                    let color = Rgba::from_slice_mut(pixel);
                    color.blend(&background);
                    if x < filled {
                        color.blend(&foreground);
                    }
                }
            }
            return;
        }
        let (elapsed, total) = (seconds(elapsed), seconds(total));
        if !self
            .badge
            .as_ref()
            .is_some_and(|(style, from, to, _)| (*style, *from, *to) == (progress, elapsed, total))
        {
            let label = format!("{}/{}", time(elapsed), time(total));
            let Ok(text) = ritsukage_annotation_core::text_image(
                &label,
                f32::from(font),
                rgba(progress.text_foreground),
            ) else {
                return;
            };
            let (w, h) = (text.width() + 16, text.height() + 8);
            let mut badge = RgbaImage::from_fn(w, h, |x, y| {
                let dx = 4u32.saturating_sub(x.min(w - 1 - x));
                let dy = 4u32.saturating_sub(y.min(h - 1 - y));
                Rgba(if dx * dx + dy * dy <= 16 {
                    rgba(progress.text_background)
                } else {
                    [0; 4]
                })
            });
            image::imageops::overlay(&mut badge, &text, 8, 4);
            self.badge = Some((progress, elapsed, total, badge));
        }
        let badge = &self.badge.as_ref().unwrap().3;
        let mut frame = image::ImageBuffer::<Rgba<u8>, _>::from_raw(width, height, pixels).unwrap();
        image::imageops::overlay(
            &mut frame,
            badge,
            i64::from(width) - i64::from(badge.width()),
            i64::from(height) - i64::from(badge.height()),
        );
    }
}
