//! Convert two scanlines at a time directly into Media Foundation's NV12 buffer.
//! Use studio-range BT.709 and average all four pixels for each chroma sample.
use ritsukage_frame_core::{FrameGeometry, PixelFormat};
use std::mem::MaybeUninit;

type Byte = MaybeUninit<u8>;

pub(super) fn convert(g: FrameGeometry, source: &[u8], dest: &mut [Byte]) {
    let width = g.width as usize;
    let (y, uv) = dest.split_at_mut(width * g.height as usize);
    #[cfg(target_arch = "x86_64")]
    if width >= 16 && std::is_x86_feature_detected!("avx2") {
        // The writer has already checked both the geometry and frame length.
        unsafe { convert_avx2(g.format, width, source, y, uv) };
        return;
    }
    for ((rows, luma), chroma) in source
        .chunks_exact(width * 8)
        .zip(y.chunks_exact_mut(width * 2))
        .zip(uv.chunks_exact_mut(width))
    {
        let (top, bottom) = rows.split_at(width * 4);
        let (y0, y1) = luma.split_at_mut(width);
        #[cfg(target_arch = "x86_64")]
        let processed = eight_pixels(g.format, top, bottom, y0, y1, chroma);
        #[cfg(not(target_arch = "x86_64"))]
        let processed = 0;
        scalar(
            g.format,
            &top[processed * 4..],
            &bottom[processed * 4..],
            &mut y0[processed..],
            &mut y1[processed..],
            &mut chroma[processed..],
        );
    }
}

// Process 16 pixels from each of two rows together. Keep the same rounding
// as the scalar path, including averaging each colour before computing UV.
#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn convert_avx2(
    format: PixelFormat,
    width: usize,
    source: &[u8],
    y: &mut [Byte],
    uv: &mut [Byte],
) {
    use std::arch::x86_64::*;
    let lanes = |bytes: [i8; 4]| _mm256_set1_epi32(i32::from_le_bytes(bytes.map(|x| x as u8)));
    // Split green across both signed dot products to keep each sum < 32768.
    let (y_weights, u_weights, v_weights) = match format {
        PixelFormat::Rgba8 => (
            lanes([47, 78, 16, 79]),
            lanes([-26, -86, 112, 0]),
            lanes([112, -102, -10, 0]),
        ),
        PixelFormat::Bgra8 => (
            lanes([16, 79, 47, 78]),
            lanes([112, -86, -26, 0]),
            lanes([-10, -102, 112, 0]),
        ),
    };
    let with_green = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        0, 1, 2, 1, 4, 5, 6, 5, 8, 9, 10, 9, 12, 13, 14, 13,
    ));
    let y_pairs = |p| _mm256_maddubs_epi16(_mm256_shuffle_epi8(p, with_green), y_weights);
    let join = |v| _mm_unpacklo_epi64(_mm256_castsi256_si128(v), _mm256_extracti128_si256::<1>(v));
    let luma = |left, right| {
        let sum = _mm256_hadd_epi16(y_pairs(left), y_pairs(right));
        let biased = _mm256_add_epi16(sum, _mm256_set1_epi16(4224));
        let ordered = _mm256_permute4x64_epi64::<0xd8>(biased);
        let scaled = _mm256_srli_epi16::<8>(ordered);
        _mm_packus_epi16(
            _mm256_castsi256_si128(scaled),
            _mm256_extracti128_si256::<1>(scaled),
        )
    };
    let mask = _mm256_set1_epi16(255);
    let mean = |left, right| {
        // The two channels in each dword cannot carry into one another.
        let sums = _mm256_hadd_epi32(left, right);
        _mm256_srli_epi16::<2>(_mm256_add_epi16(sums, _mm256_set1_epi16(2)))
    };
    let interleave = _mm256_broadcastsi128_si256(_mm_setr_epi8(
        1, 9, 3, 11, 5, 13, 7, 15, -1, -1, -1, -1, -1, -1, -1, -1,
    ));
    let chroma = |a, b, c, d| {
        let rb = |x, y| _mm256_add_epi16(_mm256_and_si256(x, mask), _mm256_and_si256(y, mask));
        let ga = |x, y| _mm256_add_epi16(_mm256_srli_epi16::<8>(x), _mm256_srli_epi16::<8>(y));
        let rb = mean(rb(a, c), rb(b, d));
        let ga = mean(ga(a, c), ga(b, d));
        let downsampled = _mm256_or_si256(rb, _mm256_slli_epi16::<8>(ga));
        let rgba = _mm256_permute4x64_epi64::<0xd8>(downsampled);
        let u = _mm256_maddubs_epi16(rgba, u_weights);
        let v = _mm256_maddubs_epi16(rgba, v_weights);
        let biased = _mm256_add_epi16(_mm256_hadd_epi16(u, v), _mm256_set1_epi16(32896u16 as i16));
        join(_mm256_shuffle_epi8(biased, interleave))
    };
    let count = width & !15;
    for ((rows, luma_rows), uv) in source
        .chunks_exact(width * 8)
        .zip(y.chunks_exact_mut(width * 2))
        .zip(uv.chunks_exact_mut(width))
    {
        let (top, bottom) = rows.split_at(width * 4);
        let (y0, y1) = luma_rows.split_at_mut(width);
        for x in (0..count).step_by(16) {
            // Each complete block supplies exactly 64 bytes per input row and
            // 16 bytes in each output plane. None of the rows need alignment.
            unsafe {
                let read =
                    |row: &[u8], pixel| _mm256_loadu_si256(row.as_ptr().add(pixel * 4).cast());
                let (a, b) = (read(top, x), read(top, x + 8));
                let (c, d) = (read(bottom, x), read(bottom, x + 8));
                _mm_storeu_si128(y0.as_mut_ptr().add(x).cast(), luma(a, b));
                _mm_storeu_si128(y1.as_mut_ptr().add(x).cast(), luma(c, d));
                _mm_storeu_si128(uv.as_mut_ptr().add(x).cast(), chroma(a, b, c, d));
            }
        }
        if count < width {
            scalar(
                format,
                &top[count * 4..],
                &bottom[count * 4..],
                &mut y0[count..],
                &mut y1[count..],
                &mut uv[count..],
            );
        }
    }
}

fn scalar(
    format: PixelFormat,
    top: &[u8],
    bottom: &[u8],
    y0: &mut [Byte],
    y1: &mut [Byte],
    uv: &mut [Byte],
) {
    let red = if format == PixelFormat::Rgba8 { 0 } else { 2 };
    for x in (0..uv.len()).step_by(2) {
        let (mut r, mut g, mut b) = (0, 0, 0);
        for (row, y) in [(top, &mut *y0), (bottom, &mut *y1)] {
            for i in [x, x + 1] {
                let p = &row[i * 4..];
                let (pr, pg, pb) = (i32::from(p[red]), i32::from(p[1]), i32::from(p[2 - red]));
                y[i].write(((47 * pr + 157 * pg + 16 * pb + 4224) >> 8) as u8);
                r += pr;
                g += pg;
                b += pb;
            }
        }
        let (r, g, b) = ((r + 2) >> 2, (g + 2) >> 2, (b + 2) >> 2);
        uv[x].write(((-26 * r - 86 * g + 112 * b + 32896) >> 8) as u8);
        uv[x + 1].write(((112 * r - 102 * g - 10 * b + 32896) >> 8) as u8);
    }
}

// SSE2 is baseline on x86-64. All three biased sums fit in unsigned 16-bit
// lanes. Only the high byte is retained, so wrapping intermediates are exact.
#[cfg(target_arch = "x86_64")]
fn eight_pixels(
    format: PixelFormat,
    top: &[u8],
    bottom: &[u8],
    y0: &mut [Byte],
    y1: &mut [Byte],
    uv: &mut [Byte],
) -> usize {
    use std::arch::x86_64::*;
    let count = uv.len() & !7;
    // SAFETY: each row contains four input bytes and one output byte per
    // pixel. The loop only accesses complete blocks and permits unaligned rows.
    unsafe {
        let channels = |p: *const u8| {
            let a = _mm_loadu_si128(p.cast());
            let b = _mm_loadu_si128(p.add(16).cast());
            let mask = _mm_set1_epi32(255);
            let channel = |a, b| _mm_packs_epi32(_mm_and_si128(a, mask), _mm_and_si128(b, mask));
            let first = channel(a, b);
            let green = channel(_mm_srli_epi32::<8>(a), _mm_srli_epi32::<8>(b));
            let third = channel(_mm_srli_epi32::<16>(a), _mm_srli_epi32::<16>(b));
            match format {
                PixelFormat::Rgba8 => [first, green, third],
                PixelFormat::Bgra8 => [third, green, first],
            }
        };
        let luma = |[r, g, b]: [__m128i; 3]| {
            let y = _mm_add_epi16(
                _mm_add_epi16(
                    _mm_mullo_epi16(r, _mm_set1_epi16(47)),
                    _mm_mullo_epi16(g, _mm_set1_epi16(157)),
                ),
                _mm_add_epi16(_mm_slli_epi16::<4>(b), _mm_set1_epi16(4224)),
            );
            _mm_packus_epi16(_mm_srli_epi16::<8>(y), _mm_setzero_si128())
        };
        let average = |a, b| {
            let sum = _mm_madd_epi16(_mm_add_epi16(a, b), _mm_set1_epi16(1));
            let mean = _mm_srli_epi32::<2>(_mm_add_epi32(sum, _mm_set1_epi32(2)));
            _mm_packs_epi32(mean, mean)
        };
        let pair = |u, v| _mm_set_epi16(v, u, v, u, v, u, v, u);
        for x in (0..count).step_by(8) {
            let a = channels(top.as_ptr().add(x * 4));
            let b = channels(bottom.as_ptr().add(x * 4));
            _mm_storel_epi64(y0.as_mut_ptr().add(x).cast(), luma(a));
            _mm_storel_epi64(y1.as_mut_ptr().add(x).cast(), luma(b));
            let term = |i: usize, coeff| {
                let c = average(a[i], b[i]);
                _mm_mullo_epi16(_mm_unpacklo_epi16(c, c), coeff)
            };
            let chroma = _mm_add_epi16(
                _mm_add_epi16(term(0, pair(-26, 112)), term(1, pair(-86, -102))),
                _mm_add_epi16(term(2, pair(112, -10)), _mm_set1_epi16(32896u16 as i16)),
            );
            let bytes = _mm_packus_epi16(_mm_srli_epi16::<8>(chroma), _mm_setzero_si128());
            _mm_storel_epi64(uv.as_mut_ptr().add(x).cast(), bytes);
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decoded(data: &[Byte]) -> Vec<u8> {
        // Test buffers are initialized before either conversion path is called.
        data.iter().map(|b| unsafe { b.assume_init() }).collect()
    }

    #[test]
    fn studio_black_white_and_chroma_order() {
        let geometry = FrameGeometry {
            width: 2,
            height: 2,
            format: PixelFormat::Rgba8,
        };
        let mut dest = [Byte::new(0); 6];
        for (pixel, y, u, v) in [
            ([0, 0, 0, 0], 16, 128, 128),
            ([255, 255, 255, 255], 235, 128, 128),
            ([255, 0, 0, 255], 63, 102, 240),
            ([0, 0, 255, 255], 32, 240, 118),
        ] {
            convert(geometry, &pixel.repeat(4), &mut dest);
            assert_eq!(decoded(&dest), [y, y, y, y, u, v]);
        }
    }

    #[test]
    fn vector_blocks_and_tail_match_scalar_for_both_layouts() {
        let src: Vec<_> = (0..26 * 8).map(|i| (i * 157 + i * i) as u8).collect();
        for format in [PixelFormat::Bgra8, PixelFormat::Rgba8] {
            let mut actual = [Byte::new(0); 26 * 3];
            convert(
                FrameGeometry {
                    width: 26,
                    height: 2,
                    format,
                },
                &src,
                &mut actual,
            );
            let mut expected = [Byte::new(0); 26 * 3];
            let (y0, rest) = expected.split_at_mut(26);
            let (y1, uv) = rest.split_at_mut(26);
            scalar(format, &src[..104], &src[104..], y0, y1, uv);
            assert_eq!(decoded(&actual), decoded(&expected));
        }
    }
}
