use super::*;
use ritsukage_image_codecs::ToneMapper;

// Convert sRGB paint and frozen cursor pixels to desktop reference white.
pub(crate) fn paint_table(image: &desktop::HdrImage) -> [[u8; 2]; 256] {
    let scale = image.sdr_white_nits() / image.reference_white_nits();
    std::array::from_fn(|v| {
        let c = v as f32 / 255.;
        let linear = if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        };
        half::f16::from_f32(linear * scale).to_le_bytes()
    })
}

pub(crate) fn preview(image: &desktop::HdrImage, mode: u8) -> RgbaImage {
    let mut output = RgbaImage::new(image.width(), image.height());
    let scale = image.reference_white_nits() / image.sdr_white_nits();
    let mapper = ToneMapper::new(scale, mode == 0);
    let convert = |input: &[u8], out: &mut [u8]| {
        let mut last = None;
        let mut mapped = [0; 4];
        for (&bytes, pixel) in input
            .as_chunks::<6>()
            .0
            .iter()
            .zip(out.as_chunks_mut::<4>().0)
        {
            if last != Some(bytes) {
                let [a, b, c, d, e, f] = bytes;
                let [r, g, b] = mapper.rgb([[a, b], [c, d], [e, f]].map(u16::from_le_bytes));
                mapped = [r, g, b, 255];
                last = Some(bytes);
            }
            *pixel = mapped;
        }
    };
    let pixels = output.len() / 4;
    let threads = (pixels / (512 * 1024))
        .clamp(1, 4)
        .min(std::thread::available_parallelism().map_or(1, usize::from));
    if threads == 1 {
        convert(image.as_bytes(), &mut output);
    } else {
        let count = pixels.div_ceil(threads);
        std::thread::scope(|scope| {
            for (src, dst) in image
                .as_bytes()
                .chunks(count * 6)
                .zip(output.chunks_mut(count * 4))
            {
                scope.spawn(move || convert(src, dst));
            }
        });
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn highlight_compression_keeps_the_colors_and_highlights_distinct() {
        let raw = [0x3c00u16, 0x4400]
            .into_iter()
            .flat_map(|v| v.to_le_bytes().repeat(3))
            .collect();
        let image = desktop::HdrImage::new(2, 1, raw, 80.);
        let compressed = preview(&image, 0);
        assert!(compressed.get_pixel(0, 0)[0] < compressed.get_pixel(1, 0)[0]);
        assert_eq!(preview(&image, 1).as_raw(), &[255; 8]);
    }
}
