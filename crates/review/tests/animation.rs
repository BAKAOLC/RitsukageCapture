use anyhow::Result;
use ritsukage_frame_core::{FrameGeometry, PixelFormat};
use ritsukage_image_codecs::{AnimationFormat, AnimationWriter};
use ritsukage_review::{export, Clip, Format, Reader};
use std::fs::File;

#[test]
fn seek_and_trim_variable_apng_delays_and_partial_frames() -> Result<()> {
    let directory = tempfile::tempdir()?;
    let source = directory.path().join("capture.apng");
    let output = directory.path().join("cut.apng");
    let geometry = FrameGeometry {
        width: 3,
        height: 2,
        format: PixelFormat::Rgba8,
    };
    let mut writer = AnimationWriter::new(
        File::create(&source)?,
        AnimationFormat::Apng,
        geometry,
        0,
        100,
    )?;
    let mut pixels = [255, 0, 0, 255].repeat(6);
    writer.write(&pixels, 41)?;
    pixels[16..20].fill(0);
    writer.write(&pixels, 84)?;
    pixels = [0, 255, 0, 255].repeat(6);
    writer.write(&pixels, 42)?;
    pixels[8..12].copy_from_slice(&[0, 0, 255, 255]);
    writer.write(&pixels, 17)?;
    writer.finish()?;

    let mut reader = Reader::open(&source)?;
    assert_eq!(reader.info.tracks, 0);
    assert_eq!(reader.info.duration_ms, 184);
    assert_eq!(reader.frame_at(170)?, &pixels);
    assert_eq!(&reader.frame_at(41)?[16..20], &[0; 4]);
    assert_eq!(&reader.frame_at(40)?[16..20], &[255, 0, 0, 255]);
    let clip = Clip {
        start_ms: 30,
        end_ms: 153,
        format: Format::Apng,
        fps: reader.info.fps,
        divisor: 1,
        quality: 100,
        audio: false,
        volumes: vec![],
        speed: 10,
    };
    export(&source, &output, &clip, |_| true)?;
    let mut cut = Reader::open(&output)?;
    assert_eq!(cut.animation_frame_ends().unwrap().as_ref(), &[11, 95, 123]);
    assert_eq!(cut.frame_at(11)?, reader.frame_at(41)?);
    assert_eq!(cut.frame_at(95)?, reader.frame_at(125)?);
    Ok(())
}
