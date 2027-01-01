use image::AnimationDecoder;
use ritsukage_frame_core::{FrameGeometry, PixelFormat};
use ritsukage_image_codecs::{
    crop_rgba, diff_rect, encode_animation, encode_static, AnimationFormat, AnimationFrame,
    AnimationWriter, DiffRect, StaticFormat,
};
use std::io::Cursor;

fn geometry() -> FrameGeometry {
    FrameGeometry {
        width: 2,
        height: 2,
        format: PixelFormat::Rgba8,
    }
}
fn frames() -> Vec<AnimationFrame> {
    vec![
        AnimationFrame {
            pixels: [255, 0, 0, 255].repeat(4),
            delay_ms: 20,
        },
        AnimationFrame {
            pixels: [0, 255, 0, 128].repeat(4),
            delay_ms: 34,
        },
    ]
}

#[test]
fn all_stage_two_animation_formats_emit_data() {
    for format in [
        AnimationFormat::Gif,
        AnimationFormat::Apng,
        AnimationFormat::WebP,
    ] {
        let data = encode_animation(format, geometry(), &frames(), 0).expect("animation encoding");
        assert!(!data.is_empty());
    }
}

#[test]
fn gif_and_webp_decode_every_encoded_frame() {
    let frames = frames();
    let gif_data = encode_animation(AnimationFormat::Gif, geometry(), &frames, 0).unwrap();
    let mut gif_decoder = gif::DecodeOptions::new();
    gif_decoder.set_color_output(gif::ColorOutput::RGBA);
    let mut reader = gif_decoder
        .read_info(std::io::Cursor::new(gif_data))
        .unwrap();
    let mut gif_frames = Vec::new();
    while let Some(frame) = reader.read_next_frame().unwrap() {
        gif_frames.push(frame.buffer.to_vec());
    }
    assert_eq!(gif_frames.len(), frames.len());
    assert_eq!(&gif_frames[0][..4], &[255, 0, 0, 255]);

    let webp_data = encode_animation(AnimationFormat::WebP, geometry(), &frames, 0).unwrap();
    let decoded = decode(AnimationFormat::WebP, &webp_data);
    assert_eq!(decoded.len(), frames.len());
    for (actual, expected) in decoded.iter().zip(frames) {
        assert_eq!(actual.buffer().dimensions(), (2, 2));
        assert_eq!(actual.buffer().as_raw(), &expected.pixels);
        assert_eq!(
            actual.delay().numer_denom_ms(),
            (expected.delay_ms as u32, 1)
        );
    }
}

fn decode(format: AnimationFormat, data: &[u8]) -> Vec<image::Frame> {
    let input = Cursor::new(data);
    match format {
        AnimationFormat::Gif => image::codecs::gif::GifDecoder::new(input)
            .unwrap()
            .into_frames(),
        AnimationFormat::Apng => image::codecs::png::PngDecoder::new(input)
            .unwrap()
            .apng()
            .unwrap()
            .into_frames(),
        AnimationFormat::WebP => image::codecs::webp::WebPDecoder::new(input)
            .unwrap()
            .into_frames(),
    }
    .collect_frames()
    .unwrap()
}

#[test]
fn streaming_merges_still_frames_preserves_odd_offsets_transparency_and_final_duration() {
    let g = FrameGeometry {
        width: 5,
        height: 5,
        format: PixelFormat::Bgra8,
    };
    for format in [
        AnimationFormat::Gif,
        AnimationFormat::Apng,
        AnimationFormat::WebP,
    ] {
        let mut writer = AnimationWriter::new(Cursor::new(Vec::new()), format, g, 0, 100).unwrap();
        let mut pixels = [0, 0, 255, 255].repeat(25);
        writer.write(&pixels, 21).unwrap();
        writer.write(&pixels, 19).unwrap();
        pixels[72..76].copy_from_slice(&[255, 0, 0, 255]);
        writer.write(&pixels, 30).unwrap();
        pixels[..4].fill(0);
        writer.write(&pixels, 50).unwrap();
        let data = writer.finish().unwrap().into_inner();
        let decoded = decode(format, &data);
        assert_eq!(decoded.len(), 3, "{format:?}");
        for (frame, ms) in decoded.iter().zip([40, 30, 50]) {
            let (num, den) = frame.delay().numer_denom_ms();
            assert_eq!(num, ms * den);
            assert_eq!(frame.buffer().dimensions(), (5, 5));
        }
        assert_eq!(decoded[0].buffer()[(3, 3)].0, [255, 0, 0, 255]);
        assert_eq!(decoded[1].buffer()[(3, 3)].0, [0, 0, 255, 255]);
        assert_eq!(decoded[2].buffer()[(3, 3)].0, [0, 0, 255, 255]);
        assert_eq!(decoded[2].buffer()[(0, 0)].0[3], 0, "{format:?}");
    }
}

#[test]
fn gif_keeps_unchanged_transparent_borders_outside_the_update() {
    let mut pixels = [255, 0, 0, 255].repeat(4);
    pixels[..4].fill(0);
    let mut writer = AnimationWriter::new(
        Cursor::new(Vec::new()),
        AnimationFormat::Gif,
        geometry(),
        0,
        100,
    )
    .unwrap();
    writer.write(&pixels, 40).unwrap();
    pixels[8..].copy_from_slice(&[0, 255, 0, 255].repeat(2));
    writer.write(&pixels, 40).unwrap();
    let data = writer.finish().unwrap().into_inner();
    let mut decoder = gif::DecodeOptions::new()
        .read_info(Cursor::new(&data))
        .unwrap();
    decoder.read_next_frame().unwrap().unwrap();
    let update = decoder.read_next_frame().unwrap().unwrap();
    assert_eq!(
        (update.left, update.top, update.width, update.height),
        (0, 1, 2, 1)
    );
    assert_eq!(
        decode(AnimationFormat::Gif, &data)[1].buffer().as_raw(),
        &pixels
    );
}

#[test]
fn lossy_webp_preserves_alpha_and_splits_long_delays() {
    let mut writer = AnimationWriter::new(
        Cursor::new(Vec::new()),
        AnimationFormat::WebP,
        geometry(),
        3,
        80,
    )
    .unwrap();
    writer
        .write(&[32, 64, 128, 128].repeat(4), 0xffffff + 10)
        .unwrap();
    let data = writer.finish().unwrap().into_inner();
    let decoded = decode(AnimationFormat::WebP, &data);
    assert_eq!(decoded.len(), 2);
    assert_eq!(decoded[0].buffer()[(1, 1)].0[3], 128);
    assert_eq!(decoded[0].delay().numer_denom_ms(), (0xffffff, 1));
    assert_eq!(decoded[1].delay().numer_denom_ms(), (10, 1));
}

#[test]
fn gif_uses_cumulative_delays_and_total_play_count() {
    let mut writer = AnimationWriter::new(
        Cursor::new(Vec::new()),
        AnimationFormat::Gif,
        geometry(),
        3,
        80,
    )
    .unwrap();
    for i in 0..30 {
        writer.write(&[i, 0, 0, 255].repeat(4), 33).unwrap();
    }
    let data = writer.finish().unwrap().into_inner();
    let mut decoder = gif::DecodeOptions::new()
        .read_info(Cursor::new(data))
        .unwrap();
    assert_eq!(decoder.repeat(), gif::Repeat::Finite(2));
    let mut duration = 0;
    while let Some(frame) = decoder.read_next_frame().unwrap() {
        duration += frame.delay;
    }
    assert_eq!(duration, 99);
}
#[test]
fn static_formats_emit_expected_headers() {
    let pixels = [10, 20, 30, 255].repeat(4);
    let png = encode_static(StaticFormat::Png, &pixels, geometry(), 90).unwrap();
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n");
    let jpeg = encode_static(StaticFormat::Jpeg, &pixels, geometry(), 90).unwrap();
    assert_eq!(&jpeg[..2], b"\xff\xd8");
    let bmp = encode_static(StaticFormat::Bmp, &pixels, geometry(), 90).unwrap();
    assert_eq!(&bmp[..2], b"BM");
    let avif = encode_static(StaticFormat::Avif, &pixels, geometry(), 70).unwrap();
    assert!(!avif.is_empty());
}

#[test]
fn apng_splits_long_delay_into_real_frames() {
    let frames = [AnimationFrame {
        pixels: [255, 0, 0, 255].repeat(4),
        delay_ms: 70_000,
    }];
    let data = encode_animation(AnimationFormat::Apng, geometry(), &frames, 0).unwrap();
    let fctl_count = data.windows(4).filter(|chunk| *chunk == b"fcTL").count();
    assert_eq!(fctl_count, 2);
}

#[test]
fn diff_and_crop_keep_single_pixel_changes() {
    let geometry = FrameGeometry {
        width: 4,
        height: 3,
        format: PixelFormat::Rgba8,
    };
    let previous = vec![0; 4 * 3 * 4];
    let mut current = previous.clone();
    let offset = (2 * 4 + 1) * 4;
    current[offset..offset + 4].copy_from_slice(&[12, 34, 56, 78]);
    let rect = diff_rect(Some(&previous), &current, geometry).unwrap();
    assert_eq!(
        rect,
        DiffRect {
            left: 1,
            top: 2,
            width: 1,
            height: 1
        }
    );
    assert_eq!(
        crop_rgba(&current, geometry, rect).unwrap(),
        vec![12, 34, 56, 78]
    );
}

#[test]
fn bgra_input_is_converted_for_static_output() {
    let geometry = FrameGeometry {
        width: 1,
        height: 1,
        format: PixelFormat::Bgra8,
    };
    let png = encode_static(StaticFormat::Png, &[3, 2, 1, 255], geometry, 90).unwrap();
    let decoded = image::load_from_memory_with_format(&png, image::ImageFormat::Png)
        .unwrap()
        .to_rgba8();
    assert_eq!(decoded.as_raw(), &[1, 2, 3, 255]);
}
