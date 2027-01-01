use std::sync::LazyLock;

// Keep the same highlight knee, RGB ratios and negative-gamut handling
// for the editor, clipboard, paired output and history previews.
static LINEAR: LazyLock<Vec<f32>> = LazyLock::new(|| {
    (0..=u16::MAX)
        .map(|bits| {
            let x = half::f16::from_bits(bits).to_f32();
            if x.is_finite() {
                x
            } else {
                0.
            }
        })
        .collect()
});
static TRANSFER: LazyLock<Vec<u8>> = LazyLock::new(|| {
    (0..=u16::MAX)
        .map(|bits| {
            let x = f32::from(bits) / 65535.;
            let v = if x <= 0.0031308 {
                12.92 * x
            } else {
                1.055 * x.powf(1. / 2.4) - 0.055
            };
            (v * 255.).round() as u8
        })
        .collect()
});

/// Maps linear scRGB half-float samples to sRGB with a display-relative exposure.
pub struct ToneMapper {
    linear: &'static [f32],
    transfer: &'static [u8],
    exposure: f32,
    compress: bool,
}

impl ToneMapper {
    pub fn new(exposure: f32, compress: bool) -> Self {
        Self {
            linear: &LINEAR,
            transfer: &TRANSFER,
            exposure,
            compress,
        }
    }

    #[inline]
    pub fn rgb(&self, samples: [u16; 3]) -> [u8; 3] {
        let mut rgb = samples.map(|v| self.linear[v as usize] * self.exposure);
        let min = rgb[0].min(rgb[1]).min(rgb[2]);
        if min < 0. {
            let l = (0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2]).max(0.);
            let sat = l / (l - min);
            rgb = rgb.map(|v| l + (v - l) * sat);
        }
        let max = rgb[0].max(rgb[1]).max(rgb[2]);
        if self.compress && max > 0.75 {
            let scale = (1. - 0.0625 / (max - 0.5)) / max;
            rgb = rgb.map(|v| v * scale);
        }
        rgb.map(|c| self.transfer[(c.clamp(0., 1.) * 65535. + 0.5) as usize])
    }
}
