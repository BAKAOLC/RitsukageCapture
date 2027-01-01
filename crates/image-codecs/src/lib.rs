mod animation;
mod hdr_png;
mod tone_map;

pub use animation::{AnimationWriter, HdrAnimationWriter};
pub use hdr_png::{decode_hdr_png, open_hdr_png, read_editing_image, HdrPng, HdrPngDecoder};
use ritsukage_frame_core::{FrameGeometry, PixelFormat};
use ritsukage_locale::tr;
pub use tone_map::ToneMapper;

use serde::{Deserialize, Serialize};
use std::io::Cursor;
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AnimationFormat {
    Gif,
    Apng,
    WebP,
}

#[derive(Debug, Clone)]
pub struct AnimationFrame {
    pub pixels: Vec<u8>,
    pub delay_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DiffRect {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Error)]
pub enum CodecError {
    #[error("{}", tr!(invalid_image_dimensions))]
    InvalidDimensions,
    #[error("{}", tr!(encoder_invalid_buffer_size, expected, actual))]
    InvalidFrameLength { expected: usize, actual: usize },
    #[error("{}", tr!(encoder_no_frames))]
    EmptyAnimation,
    #[error("{} ({})", tr!(encoder_error), .0)]
    Encoder(String),
    #[error("{} ({})",tr!(could_not_decode_the_image),.0)]
    Decoder(String),
    #[error("{} ({})", tr!(codec_format_unsupported), .0)]
    UnsupportedFormat(String),
}

pub fn diff_rect(
    previous: Option<&[u8]>,
    current: &[u8],
    geometry: FrameGeometry,
) -> Result<DiffRect, CodecError> {
    let expected = geometry
        .byte_len()
        .map_err(|_| CodecError::InvalidDimensions)?;
    if current.len() != expected {
        return Err(CodecError::InvalidFrameLength {
            expected,
            actual: current.len(),
        });
    }
    let Some(previous) = previous else {
        return Ok(DiffRect {
            left: 0,
            top: 0,
            width: geometry.width,
            height: geometry.height,
        });
    };
    if previous.len() != expected {
        return Err(CodecError::InvalidFrameLength {
            expected,
            actual: previous.len(),
        });
    }
    // Ignore identical rows with a single slice comparison. For changed rows only
    // pixels outside the already known horizontal bounds can enlarge the result.
    let stride = geometry.width as usize * 4;
    if stride == 0 {
        return Err(CodecError::InvalidDimensions);
    }
    let (mut left, mut top, mut right, mut bottom) = (stride, geometry.height, 0usize, 0);
    for (y, (old, new)) in previous
        .chunks_exact(stride)
        .zip(current.chunks_exact(stride))
        .enumerate()
    {
        if old == new {
            continue;
        }
        top = top.min(y as u32);
        bottom = y as u32 + 1;
        if let Some(i) = old[..left]
            .iter()
            .zip(&new[..left])
            .position(|(a, b)| a != b)
        {
            left = i & !3;
        }
        if let Some(i) = old[right..]
            .iter()
            .zip(&new[right..])
            .rposition(|(a, b)| a != b)
        {
            right += (i & !3) + 4;
        }
    }
    Ok(if bottom == 0 {
        DiffRect::default()
    } else {
        DiffRect {
            left: (left / 4) as u32,
            top,
            width: ((right - left) / 4) as u32,
            height: bottom - top,
        }
    })
}
pub fn crop_rgba(
    pixels: &[u8],
    geometry: FrameGeometry,
    rect: DiffRect,
) -> Result<Vec<u8>, CodecError> {
    let expected = geometry
        .byte_len()
        .map_err(|_| CodecError::InvalidDimensions)?;
    if pixels.len() != expected {
        return Err(CodecError::InvalidFrameLength {
            expected,
            actual: pixels.len(),
        });
    }
    if rect.width == 0
        || rect.height == 0
        || rect.left.checked_add(rect.width).is_none()
        || rect.top.checked_add(rect.height).is_none()
        || rect.left + rect.width > geometry.width
        || rect.top + rect.height > geometry.height
    {
        return Err(CodecError::InvalidDimensions);
    }
    let mut result = Vec::new();
    copy_rect(pixels, geometry, rect, &mut result);
    Ok(result)
}

fn copy_rect(pixels: &[u8], geometry: FrameGeometry, rect: DiffRect, out: &mut Vec<u8>) {
    let stride = geometry.width as usize * 4;
    let offset = rect.left as usize * 4;
    let size = rect.width as usize * 4;
    out.clear();
    out.reserve(size * rect.height as usize);
    for row in pixels
        .chunks_exact(stride)
        .skip(rect.top as usize)
        .take(rect.height as usize)
    {
        out.extend_from_slice(&row[offset..offset + size]);
    }
}

pub fn encode_animation(
    format: AnimationFormat,
    geometry: FrameGeometry,
    frames: &[AnimationFrame],
    loops: u16,
) -> Result<Vec<u8>, CodecError> {
    let mut writer = AnimationWriter::new(Cursor::new(Vec::new()), format, geometry, loops, 100)?;
    for frame in frames {
        writer.write_distinct(&frame.pixels, frame.delay_ms)?;
    }
    Ok(writer.finish()?.into_inner())
}

fn encoder_error(e: impl std::fmt::Display) -> CodecError {
    CodecError::Encoder(e.to_string())
}

pub fn encode_from_source(
    format: AnimationFormat,
    g: FrameGeometry,
    delays: &[u64],
    loops: u16,
    mut load: impl FnMut(usize, &mut [u8]) -> Result<(), CodecError>,
) -> Result<Vec<u8>, CodecError> {
    let mut writer = AnimationWriter::new(Cursor::new(Vec::new()), format, g, loops, 100)?;
    let mut pixels = vec![0; g.byte_len().map_err(|_| CodecError::InvalidDimensions)?];
    for (index, &delay) in delays.iter().enumerate() {
        load(index, &mut pixels)?;
        writer.write_distinct(&pixels, delay)?;
    }
    Ok(writer.finish()?.into_inner())
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum StaticFormat {
    Png,
    Jpeg,
    Bmp,
    Avif,
}

pub fn encode_static(
    format: StaticFormat,
    pixels: &[u8],
    geometry: FrameGeometry,
    quality: u8,
) -> Result<Vec<u8>, CodecError> {
    let mut bytes = Vec::new();
    write_static(&mut bytes, format, pixels, geometry, quality)?;
    Ok(bytes)
}

/// Encode to a caller-provided writer so file exports need no encoded image buffer.
pub fn write_static(
    output: &mut dyn std::io::Write,
    format: StaticFormat,
    pixels: &[u8],
    geometry: FrameGeometry,
    quality: u8,
) -> Result<(), CodecError> {
    let expected = geometry
        .byte_len()
        .map_err(|_| CodecError::InvalidDimensions)?;
    if pixels.len() != expected {
        return Err(CodecError::InvalidFrameLength {
            expected,
            actual: pixels.len(),
        });
    }
    let mut converted;
    let pixels = if geometry.format == PixelFormat::Bgra8 {
        converted = pixels.to_vec();
        for p in converted.chunks_exact_mut(4) {
            p.swap(0, 2)
        }
        &converted[..]
    } else {
        pixels
    };
    match format {
        StaticFormat::Avif => {
            let encoder = image::codecs::avif::AvifEncoder::new_with_speed_quality(
                output,
                6,
                quality.clamp(1, 100),
            );
            image::ImageEncoder::write_image(
                encoder,
                pixels,
                geometry.width,
                geometry.height,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(encoder_error)?;
        }
        StaticFormat::Png => {
            let encoder = image::codecs::png::PngEncoder::new(output);
            image::ImageEncoder::write_image(
                encoder,
                pixels,
                geometry.width,
                geometry.height,
                image::ExtendedColorType::Rgba8,
            )
            .map_err(|error| CodecError::Encoder(error.to_string()))?;
        }
        StaticFormat::Jpeg => {
            // encode_image consumes RGBA through the same RGB-to-YCbCr path
            // as RGB8. Borrow the source instead of allocating a second frame.
            let rgba = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
                geometry.width,
                geometry.height,
                pixels,
            )
            .ok_or(CodecError::InvalidDimensions)?;
            image::codecs::jpeg::JpegEncoder::new_with_quality(output, quality.clamp(1, 100))
                .encode_image(&rgba)
                .map_err(encoder_error)?;
        }
        StaticFormat::Bmp => {
            let mut writer = output;
            let mut encoder = image::codecs::bmp::BmpEncoder::new(&mut writer);
            encoder
                .encode(
                    pixels,
                    geometry.width,
                    geometry.height,
                    image::ExtendedColorType::Rgba8,
                )
                .map_err(|error| CodecError::Encoder(error.to_string()))?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;

    fn geometry() -> FrameGeometry {
        FrameGeometry {
            width: 4,
            height: 3,
            format: PixelFormat::Rgba8,
        }
    }

    #[test]
    fn diff_rect_is_minimal_and_empty_for_static_frame() {
        let old = vec![0; 4 * 3 * 4];
        let mut new = old.clone();
        new[(2 * 4 + 1) * 4] = 255;
        assert_eq!(
            diff_rect(Some(&old), &new, geometry()).unwrap(),
            DiffRect {
                left: 1,
                top: 2,
                width: 1,
                height: 1
            }
        );
        assert_eq!(diff_rect(Some(&old), &old, geometry()).unwrap().width, 0);
    }

    #[test]
    fn gif_and_apng_have_expected_signatures() {
        let frames = [
            AnimationFrame {
                pixels: [255, 0, 0, 255].repeat(4),
                delay_ms: 20,
            },
            AnimationFrame {
                pixels: [0, 0, 255, 255].repeat(4),
                delay_ms: 34,
            },
        ];
        let gif = encode_animation(
            AnimationFormat::Gif,
            FrameGeometry {
                width: 2,
                height: 2,
                format: PixelFormat::Rgba8,
            },
            &frames,
            0,
        )
        .unwrap();
        assert_eq!(&gif[..6], b"GIF89a");
        let apng = encode_animation(
            AnimationFormat::Apng,
            FrameGeometry {
                width: 2,
                height: 2,
                format: PixelFormat::Rgba8,
            },
            &frames,
            0,
        )
        .unwrap();
        assert_eq!(&apng[..8], b"\x89PNG\r\n\x1a\n");
        assert!(apng.windows(4).any(|chunk| chunk == b"acTL"));
    }
}
