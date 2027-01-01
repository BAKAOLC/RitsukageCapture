#![cfg(windows)]
use anyhow::Result;
use ritsukage_frame_core::{FrameGeometry, PixelFormat};
use ritsukage_review::{export, Clip, Format, Reader};
use ritsukage_video_core::{AudioCodec, VideoCodec, VideoContainer, VideoProfile};
use ritsukage_video_windows::Mp4Writer;

#[test]
#[ignore = "Uses Windows HEVC Main10, P010 decoding and AAC"]
fn review_hdr_main10_with_audio() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let src = dir.path().join("test.hdr.mp4");
    let path = dir.path().join("cut.hdr.mp4");
    let profile = VideoProfile {
        width: 1280,
        height: 720,
        fps: 30,
        container: VideoContainer::Mp4,
        codec: VideoCodec::Hevc,
        audio: Some(AudioCodec::Aac),
    };
    let mut writer = Mp4Writer::create_tracks_with_quality(&src, profile, 1, 85)?;
    let area = (profile.width * profile.height) as usize;
    let mut raw = vec![512 << 6; area * 3 / 2];
    raw[..area / 2].fill(64 << 6);
    raw[area / 2..area].fill(800 << 6);
    for i in 0..12 {
        writer.write_p010(i * 1_000_000_000 / 30, (i + 1) * 1_000_000_000 / 30, &raw)?;
        writer.write_audio(&[0.; 3200])?;
    }
    writer.finish()?;
    let mut input = Reader::open(&src)?;
    assert!(input.is_hdr());
    assert_eq!(input.info.tracks, 1);
    assert_eq!((input.info.width, input.info.height), (1280, 720));
    let frame = input.frame_at(100)?;
    assert!(
        frame[0] < 20 && frame[area * 3] > 230,
        "top {:?}, bottom {:?}, end {:?}",
        &frame[..4],
        &frame[area * 3..][..4],
        &frame[frame.len() - 4..]
    );
    let mut rgba = Vec::new();
    assert!(input.read_hdr_at(100, &mut rgba)?);
    assert_eq!(rgba.len(), area * 4);
    assert!(half::f16::from_bits(rgba[0]).to_f32() < 0.01);
    assert!(half::f16::from_bits(rgba[area * 3]).to_f32() > 10.);
    assert_eq!(rgba[area * 3 + 3], half::f16::ONE.to_bits());
    assert!(!input.read_hdr_at(100, &mut rgba)?);
    drop(input);
    let mut clip = Clip {
        start_ms: 40,
        end_ms: 310,
        format: Format::Mp4,
        fps: 30,
        divisor: 2,
        quality: 85,
        audio: true,
        volumes: vec![100],
        speed: 10,
    };
    export(&src, &path, &clip, |_| true)?;
    let output = Reader::open(&path)?;
    assert!(output.is_hdr());
    assert_eq!(
        (output.info.width, output.info.height, output.info.tracks),
        (640, 360, 1)
    );
    let animation = dir.path().join("cut.hdr.png");
    clip.format = Format::Apng;
    assert!(export(&src, &animation, &clip, |_| true).is_err());
    clip.audio = false;
    export(&src, &animation, &clip, |_| true)?;
    let mut output = Reader::open(&animation)?;
    assert!(output.is_hdr());
    assert_eq!(output.info.duration_ms, 270);
    assert!(output.frame_at(80)?[640 * 360 * 3] > 230);
    Ok(())
}

#[test]
#[ignore = "Uses the native Media Foundation H.264 and AAC encoders"]
fn cut_mp4_with_audio() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let source = dir.path().join("test.mp4");
    let dest = dir.path().join("cut.mp4");
    let profile = VideoProfile {
        container: VideoContainer::Mp4,
        codec: VideoCodec::H264,
        audio: Some(AudioCodec::Aac),
        width: 320,
        height: 240,
        fps: 25,
    };
    let mut writer = Mp4Writer::create(&source, profile)?;
    let geometry = FrameGeometry {
        width: 320,
        height: 240,
        format: PixelFormat::Rgba8,
    };
    let mut pixels = [240, 20, 30, 255].repeat(320 * 240);
    let tone: Vec<_> = (0..1920)
        .flat_map(|i| [(i as f32 * std::f32::consts::TAU / 80.).sin() * 0.15; 2])
        .collect();
    for i in 0..50 {
        if i == 25 {
            pixels = [16, 25, 235, 255].repeat(320 * 240);
        }
        pixels[320 * 200 * 4..].fill(0);
        writer.write_frame(i * 40_000_000, (i + 1) * 40_000_000, geometry, &pixels)?;
        writer.write_audio(&tone)?;
    }
    writer.finish()?;
    let mut input = Reader::open(&source)?;
    assert_eq!(input.info.tracks, 1);
    assert!(input.frame_at(1430)?[2] > 160);
    assert!(input.frame_at(410)?[0] > 160);
    let clip = Clip {
        start_ms: 400,
        end_ms: 1600,
        format: Format::Mp4,
        fps: 25,
        divisor: 2,
        quality: 83,
        audio: true,
        volumes: vec![75],
        speed: 10,
    };
    export(&source, &dest, &clip, |_| true)?;
    let mut out = Reader::open(&dest)?;
    assert_eq!(
        (out.info.width, out.info.height, out.info.tracks),
        (160, 120, 1)
    );
    assert!(out.info.duration_ms.abs_diff(1200) <= 50, "{:?}", out.info);
    assert!(out.frame_at(300)?[0] > 160);
    assert!(out.frame_at(1000)?[2] > 160);
    let fast = dir.path().join("fast.mp4");
    let mut faster = clip.clone();
    faster.speed = 20;
    export(&source, &fast, &faster, |_| true)?;
    let mut fast = Reader::open(&fast)?;
    assert!(fast.info.duration_ms.abs_diff(600) <= 50, "{:?}", fast.info);
    assert!(fast.frame_at(400)?[2] > 160);
    let cancel = dir.path().join("cancel.mp4");
    assert!(export(&source, &cancel, &clip, |progress| progress < 0.1).is_err());
    assert!(!cancel.try_exists()?);
    Ok(())
}
