#![cfg(windows)]
use ritsukage_audio_core::{AudioSource, AudioSourceStream};
use ritsukage_frame_core::{FrameGeometry, PixelFormat};
use ritsukage_video_core::*;
use ritsukage_video_windows::*;
use windows::{
    core::HSTRING,
    Win32::{Media::MediaFoundation::*, System::Com::*},
};

// Read the encoded streams back through the system decoder. Checking the
// container signature alone cannot detect swapped channels or a truncated track.
fn verify_recording(path: &std::path::Path) {
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
        MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None).unwrap();
        let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let audio = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;
        let mut ends = [0i64; 2];
        for (i, (stream, codec)) in [(video, MFVideoFormat_H264), (audio, MFAudioFormat_AAC)]
            .into_iter()
            .enumerate()
        {
            let ty = reader.GetNativeMediaType(stream, 0).unwrap();
            assert_eq!(ty.GetGUID(&MF_MT_SUBTYPE).unwrap(), codec);
            if stream == video {
                let decoded = MFCreateMediaType().unwrap();
                decoded
                    .SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)
                    .unwrap();
                decoded
                    .SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)
                    .unwrap();
                reader.SetCurrentMediaType(stream, None, &decoded).unwrap();
            }
            let mut frames = 0;
            loop {
                let (mut flags, mut t, mut sample) = (0, 0, None);
                reader
                    .ReadSample(
                        stream,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut t),
                        Some(&mut sample),
                    )
                    .unwrap();
                assert_eq!(flags & MF_SOURCE_READERF_ERROR.0 as u32, 0);
                if let Some(sample) = sample {
                    if stream == video && frames == 0 {
                        let buffer = sample.ConvertToContiguousBuffer().unwrap();
                        let mut ptr = std::ptr::null_mut();
                        let mut len = 0;
                        buffer.Lock(&mut ptr, None, Some(&mut len)).unwrap();
                        let bytes = std::slice::from_raw_parts(ptr, len as usize);
                        let top = bytes[320 * 60 + 160];
                        let bottom = bytes[320 * 180 + 160];
                        buffer.Unlock().unwrap();
                        assert!(
                            top.saturating_sub(bottom) > 12,
                            "expected red above blue, Y={top}/{bottom}"
                        );
                    }
                    frames += 1;
                    ends[i] = t + sample.GetSampleDuration().unwrap();
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
            }
            if stream == video {
                assert_eq!(frames, 30);
            }
        }
        drop(reader);
        MFShutdown().unwrap();
        CoUninitialize();
        // AAC stores whole 1024-sample packets and can add one packet of padding.
        println!("stream ends (100 ns) {ends:?}");
        assert!(ends[0].abs_diff(10_000_000) <= 10_000);
        assert!(ends[0].abs_diff(ends[1]) <= 230_000);
    }
}

fn profile() -> VideoProfile {
    VideoProfile {
        width: 320,
        height: 240,
        fps: 30,
        container: VideoContainer::Mp4,
        codec: VideoCodec::H264,
        audio: Some(AudioCodec::Aac),
    }
}
#[test]
fn rejects_unsupported_formats() {
    let mut p = profile();
    p.width = 321;
    assert!(validate_system_profile(&p).is_err());
    p.width = 320;
    p.audio = Some(AudioCodec::Opus);
    assert!(validate_system_profile(&p).is_err());
}
#[test]
#[ignore = "Requires Windows Media Foundation and local codecs"]
fn encode_and_cancel() {
    println!("{:?}", video_capabilities());
    validate_system_profile(&profile()).unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("录制.mp4");
    let g = FrameGeometry {
        width: 320,
        height: 240,
        format: PixelFormat::Rgba8,
    };
    let mut pixels = [255, 0, 0, 255].repeat(320 * 240);
    pixels[320 * 120 * 4..].copy_from_slice(&[0, 0, 255, 255].repeat(320 * 120));
    let mut writer = Mp4Writer::create(&file, profile()).unwrap();
    writer.write_frame(0, 33333333, g, &pixels).unwrap();
    assert!(writer
        .write_frame(10_000_000, 40_000_000, g, &pixels)
        .is_err());
    writer.cancel();
    assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    let mut writer = Mp4Writer::create(&file, profile()).unwrap();
    for n in 0..30 {
        writer
            .write_frame(
                n * 1_000_000_000 / 30,
                (n + 1) * 1_000_000_000 / 30,
                g,
                &pixels,
            )
            .unwrap();
        let tone: Vec<_> = (0..1600)
            .flat_map(|i| {
                [(((n * 1600 + i) as f32) * std::f32::consts::TAU * 440. / 48000.).sin() * 0.25; 2]
            })
            .collect();
        writer.write_audio(&tone).unwrap();
    }
    writer.finish().unwrap();
    assert!(Mp4Writer::create(&file, profile()).is_err());
    verify_recording(&file);
    if let Ok(out) = std::env::var("CAPTURE_TEST_OUTPUT") {
        std::fs::copy(&file, out).unwrap();
    }
}

#[test]
#[ignore = "Requires a Windows Media Foundation HEVC Main10 encoder"]
fn encode_hdr_main10() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("hdr.mp4");
    let profile = VideoProfile {
        codec: VideoCodec::Hevc,
        width: 1280,
        height: 720,
        ..profile()
    };
    let available = hdr_available();
    println!("HEVC Main10 P010 available = {available}");
    let mut writer = Mp4Writer::create_tracks_with_quality(&file, profile, 1, 75).unwrap();
    assert!(available);
    let area = (profile.width * profile.height) as usize;
    let mut pixels = vec![512u16 << 6; area * 3 / 2];
    pixels[..area / 2].fill(64 << 6);
    pixels[area / 2..area].fill(800 << 6);
    assert!(writer.write_p010(0, 33_333_333, &pixels[..area]).is_err());
    for n in 0..6 {
        writer
            .write_p010(
                n * 1_000_000_000 / 30,
                (n + 1) * 1_000_000_000 / 30,
                &pixels,
            )
            .unwrap();
        writer.write_audio(&[0.; 3200]).unwrap();
    }
    writer.finish().unwrap();
    // Verify what the encoder actually produced, even without a HEVC decoder.
    let bytes = std::fs::read(file).unwrap();
    let offset = bytes.windows(4).position(|tag| tag == b"hvcC").unwrap() + 4;
    let config = &bytes[offset..];
    assert_eq!(config[1] & 31, 2, "HEVC Main10");
    assert_eq!(config[16] & 3, 1, "4:2:0");
    assert_eq!(config[17] & 7, 2, "10-bit luma");
    assert_eq!(config[18] & 7, 2, "10-bit chroma");
    // ISO/IEC 23091-2 colour indices: BT.2020 primaries, PQ, BT.2020 NCL, limited range.
    let color = b"colrnclx\x00\x09\x00\x10\x00\x09\x00";
    assert!(bytes.windows(color.len()).any(|tag| tag == color));
    assert!(bytes.windows(4).any(|tag| tag == b"mp4a"));
}

#[test]
#[ignore = "Requires Windows Media Foundation with multiple AAC tracks"]
fn encode_independent_audio_tracks() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("tracks.mp4");
    let profile = profile();
    let mut writer = Mp4Writer::create_tracks_with_quality(&file, profile, 2, 90).unwrap();
    let geometry = FrameGeometry {
        width: profile.width,
        height: profile.height,
        format: PixelFormat::Bgra8,
    };
    let pixels = vec![128; geometry.byte_len().unwrap()];
    for n in 0..6 {
        writer
            .write_frame(
                n * 1_000_000_000 / 30,
                (n + 1) * 1_000_000_000 / 30,
                geometry,
                &pixels,
            )
            .unwrap();
        writer.write_audio_track(0, &[0.; 3200]).unwrap();
        writer.write_audio_track(1, &[0.05; 3200]).unwrap();
    }
    writer.finish().unwrap();
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
        MFStartup(MF_VERSION, MFSTARTUP_FULL).unwrap();
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(file.as_os_str()), None).unwrap();
        let tracks = (0..3)
            .filter(|&i| {
                reader
                    .GetNativeMediaType(i, 0)
                    .unwrap()
                    .GetGUID(&MF_MT_SUBTYPE)
                    .unwrap()
                    == MFAudioFormat_AAC
            })
            .count();
        drop(reader);
        MFShutdown().unwrap();
        CoUninitialize();
        assert_eq!(tracks, 2);
    }
}

#[test]
#[ignore = "Reads the default Windows audio endpoints in memory"]
fn audio_devices() {
    let caps = audio_capabilities();
    println!("{caps:?}");
    for (source, present) in [
        (AudioSource::System, caps.system),
        (AudioSource::Microphone, caps.microphone),
    ] {
        if !present {
            continue;
        }
        let mut stream = WasapiStream::open(source).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(160));
        let mut samples = vec![0.; 9600];
        assert_eq!(stream.read_samples(0, &mut samples).unwrap(), samples.len());
        assert!(samples.iter().all(|s| s.is_finite()));
        println!(
            "{source:?} nonzero {}",
            samples.iter().filter(|s| **s != 0.).count()
        );
        stream.close();
    }
}
