use anyhow::{ensure, Result};
use ritsukage_frame_core::FrameGeometry;
use ritsukage_locale::tr;

/// Visible dimensions follow the original recorder's integer divisor. Add a
/// duplicate edge to a video frame when 4:2:0 needs an even storage size.
pub(super) struct Scale {
    source: FrameGeometry,
    pub visible: FrameGeometry,
    pub output: FrameGeometry,
    columns: Vec<usize>,
    rows: Vec<usize>,
}

pub(super) fn boundaries(source: u32, output: u32) -> Vec<usize> {
    (0..=output)
        .map(|i| (u64::from(i) * u64::from(source) / u64::from(output)) as usize)
        .collect()
}

pub fn preview_size(width: u32, height: u32, density: f64, video: bool) -> Result<[u32; 2]> {
    Scale::visible_size(
        FrameGeometry {
            width,
            height,
            format: ritsukage_frame_core::PixelFormat::Rgba8,
        },
        density,
        1,
        video,
    )
}

impl Scale {
    #[cfg(test)]
    pub fn new(source: FrameGeometry, divisor: u32, video: bool) -> Result<Self> {
        Self::with_density(source, 1.0, divisor, video)
    }

    fn visible_size(
        source: FrameGeometry,
        density: f64,
        divisor: u32,
        video: bool,
    ) -> Result<[u32; 2]> {
        ensure!(
            source.width > 0 && source.height > 0,
            tr!(capture_source_invalid_dimensions)
        );
        // Match RecordingOptions.Width/Height: first ceil to a whole logical
        // pixel, then divide. Sample once, directly from the source frame.
        let dimension = |n: u32| ((f64::from(n) * density).ceil() as u32 / divisor).max(1);
        let mut width = dimension(source.width);
        let mut height = dimension(source.height);
        if video {
            let (max_w, max_h) = if width < height {
                (2160, 3840)
            } else {
                (3840, 2160)
            };
            let scale = (max_w as f64 / width as f64).min(max_h as f64 / height as f64);
            if scale < 1.0 {
                width = ((width as f64 * scale).floor() as u32).max(1);
                height = ((height as f64 * scale).floor() as u32).max(1);
            }
        } else {
            ensure!(
                width <= 65535
                    && height <= 65535
                    && u64::from(width) * u64::from(height) <= 64 * 1024 * 1024,
                tr!(animation_reduce_recording_size)
            );
        }
        Ok([width, height])
    }

    pub fn with_density(
        source: FrameGeometry,
        density: f64,
        divisor: u32,
        video: bool,
    ) -> Result<Self> {
        let [width, height] = Self::visible_size(source, density, divisor, video)?;
        let visible = FrameGeometry {
            width,
            height,
            format: source.format,
        };
        let output = if video {
            FrameGeometry {
                width: width.next_multiple_of(2),
                height: height.next_multiple_of(2),
                ..visible
            }
        } else {
            visible
        };
        let (columns, rows) = if source == visible && source == output {
            (Vec::new(), Vec::new())
        } else {
            (
                boundaries(source.width, width),
                boundaries(source.height, height),
            )
        };
        Ok(Self {
            source,
            visible,
            output,
            columns,
            rows,
        })
    }

    pub fn direct(&self) -> bool {
        self.source == self.output && self.source == self.visible
    }

    pub fn render(&self, src: &[u8], dest: &mut Vec<u8>) -> Result<()> {
        ensure!(
            src.len() == self.source.byte_len()?,
            tr!(capture_invalid_frame_size)
        );
        if self.direct() {
            dest.clear();
            dest.extend_from_slice(src);
            return Ok(());
        }
        dest.resize(self.output.byte_len()?, 0);
        let width = self.visible.width as usize;
        let stride = self.source.width as usize * 4;
        let out_stride = self.output.width as usize * 4;
        let same = self.source == self.visible;
        let half = self.source.width == self.visible.width * 2
            && self.source.height == self.visible.height * 2;
        #[cfg(target_arch = "x86_64")]
        let vector_half = half && width >= 8 && std::is_x86_feature_detected!("avx2");
        for (row, ys) in dest.chunks_exact_mut(out_stride).zip(self.rows.windows(2)) {
            let source = &src[ys[0] * stride..ys[1] * stride];
            let line = &mut row[..width * 4];
            if same {
                line.copy_from_slice(source);
            } else if half {
                let (a, b) = source.split_at(stride);
                #[cfg(target_arch = "x86_64")]
                let offset = if vector_half {
                    // The two full source rows contain exactly twice the visible width.
                    unsafe { half_avx2(a, b, line) }
                } else {
                    0
                };
                #[cfg(not(target_arch = "x86_64"))]
                let offset = 0;
                half_row(&a[offset * 2..], &b[offset * 2..], &mut line[offset..]);
            } else {
                // Cover the entire selected area, including partial edge blocks.
                for (pixel, xs) in line.chunks_exact_mut(4).zip(self.columns.windows(2)) {
                    let mut sums = [0u32; 4];
                    for scan in source.chunks_exact(stride) {
                        for sample in scan[xs[0] * 4..xs[1] * 4].chunks_exact(4) {
                            for i in 0..4 {
                                sums[i] += u32::from(sample[i]);
                            }
                        }
                    }
                    let count = ((xs[1] - xs[0]) * (ys[1] - ys[0])) as u32;
                    for i in 0..4 {
                        pixel[i] = ((sums[i] + count / 2) / count) as u8;
                    }
                }
            }
            if self.visible.width != self.output.width {
                row.copy_within(width * 4 - 4..width * 4, width * 4);
            }
        }
        if self.visible.height != self.output.height {
            let split = self.visible.height as usize * out_stride;
            dest.copy_within(split - out_stride..split, split);
        }
        Ok(())
    }
}

fn half_row(a: &[u8], b: &[u8], line: &mut [u8]) {
    for ((px, top), bottom) in line
        .chunks_exact_mut(4)
        .zip(a.chunks_exact(8))
        .zip(b.chunks_exact(8))
    {
        for i in 0..4 {
            let sum = u16::from(top[i])
                + u16::from(top[i + 4])
                + u16::from(bottom[i])
                + u16::from(bottom[i + 4]);
            px[i] = ((sum + 2) >> 2) as u8;
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn half_avx2(top: &[u8], bottom: &[u8], line: &mut [u8]) -> usize {
    use std::arch::x86_64::*;
    // Pair corresponding channels of adjacent pixels, then sum all four
    // samples before rounding. Two successive byte averages would bias ties.
    let order = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        0, 4, 1, 5, 2, 6, 3, 7, 8, 12, 9, 13, 10, 14, 11, 15,
    ));
    let ones = _mm256_set1_epi8(1);
    let rounding = _mm256_set1_epi16(2);
    let pair = |row: &[u8], offset| {
        let rgba = _mm256_loadu_si256(row.as_ptr().add(offset).cast());
        _mm256_maddubs_epi16(_mm256_shuffle_epi8(rgba, order), ones)
    };
    let mean = |offset| {
        let sum = _mm256_add_epi16(pair(top, offset), pair(bottom, offset));
        _mm256_srli_epi16::<2>(_mm256_add_epi16(sum, rounding))
    };
    for (i, dst) in line.chunks_exact_mut(32).enumerate() {
        let packed = _mm256_packus_epi16(mean(i * 64), mean(i * 64 + 32));
        _mm256_storeu_si256(
            dst.as_mut_ptr().cast(),
            _mm256_permute4x64_epi64::<0xd8>(packed),
        );
    }
    line.len() / 32 * 32
}

#[cfg(test)]
mod tests {
    use super::*;
    use ritsukage_frame_core::PixelFormat;

    fn geometry(width: u32, height: u32) -> FrameGeometry {
        FrameGeometry {
            width,
            height,
            format: PixelFormat::Rgba8,
        }
    }

    #[test]
    fn logical_pixels_precede_division_and_even_video_padding() {
        let scale = Scale::with_density(geometry(1919, 1082), 1. / 1.5, 2, true).unwrap();
        assert_eq!(scale.visible, geometry(640, 361));
        assert_eq!(scale.output, geometry(640, 362));
        let gif = Scale::with_density(geometry(5, 1), 1. / 1.25, 1, false).unwrap();
        assert_eq!(gif.output, geometry(4, 1));
    }

    #[test]
    fn odd_video_replicates_edges_without_losing_selected_pixels() {
        let scale = Scale::new(geometry(3, 1), 1, true).unwrap();
        let mut frame = vec![];
        scale
            .render(&[1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255], &mut frame)
            .unwrap();
        assert_eq!(scale.output, geometry(4, 2));
        assert_eq!(
            frame,
            [1, 2, 3, 255, 4, 5, 6, 255, 7, 8, 9, 255, 7, 8, 9, 255].repeat(2)
        );
        assert_eq!(
            Scale::new(geometry(3, 1), 1, false).unwrap().output,
            geometry(3, 1)
        );
    }

    #[test]
    fn downscale_averages_color_channels_including_partial_edges() {
        let source: Vec<u8> = (0..4 * 38 * 6).map(|i| (i * 87 + i / 3) as u8).collect();
        let mut expected = Vec::new();
        for rows in source.chunks_exact(38 * 8) {
            let (a, b) = rows.split_at(38 * 4);
            let mut line = [0u8; 19 * 4];
            half_row(a, b, &mut line);
            expected.extend_from_slice(&line);
        }
        let mut scaled = Vec::new();
        Scale::new(geometry(38, 6), 2, false)
            .unwrap()
            .render(&source, &mut scaled)
            .unwrap();
        assert_eq!(scaled, expected);
        let mut frame = vec![];
        let scale = Scale::new(geometry(2, 2), 2, true).unwrap();
        scale
            .render(
                &[
                    0, 1, 2, 255, 10, 11, 12, 255, 20, 21, 22, 255, 30, 31, 32, 255,
                ],
                &mut frame,
            )
            .unwrap();
        assert_eq!(frame, [15, 16, 17, 255].repeat(4));
        let scale = Scale::new(geometry(5, 1), 2, false).unwrap();
        scale
            .render(
                &[
                    0, 1, 2, 255, 10, 11, 12, 255, 20, 21, 22, 255, 30, 31, 32, 255, 40, 41, 42,
                    255,
                ],
                &mut frame,
            )
            .unwrap();
        assert_eq!(frame, [5, 6, 7, 255, 30, 31, 32, 255]);
        assert_eq!(
            Scale::new(geometry(7680, 4320), 2, true).unwrap().output,
            geometry(3840, 2160)
        );
        assert_eq!(
            Scale::new(geometry(4320, 7680), 1, true).unwrap().output,
            geometry(2160, 3840)
        );
    }
}
