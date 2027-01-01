use ritsukage_locale::tr;
#[cfg(any(test, target_os = "linux"))]
use ritsukage_video_core::{AudioCodec, VideoCodec, VideoContainer, VideoProfile};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformVideoError {
    #[error("{}{}", tr!(linux_encoder_unavailable_prefix), .0)]
    Unavailable(String),
    #[error("{}{}", tr!(gstreamer_pipeline_error_prefix), .0)]
    Pipeline(String),
    #[error("{}{}", tr!(media_output_file_error_prefix), .0)]
    File(#[from] std::io::Error),
    #[error("{}", tr!(media_invalid_timestamp_track_or_format))]
    InvalidSample,
}

#[cfg(target_os = "linux")]
mod audio;
#[cfg(target_os = "linux")]
mod device;
#[cfg(target_os = "linux")]
mod writer;

#[cfg(target_os = "linux")]
pub use audio::PulseStream;
#[cfg(target_os = "linux")]
pub use device::{audio_capabilities, audio_devices};
#[cfg(target_os = "linux")]
pub use writer::{validate_system_profile, video_capabilities, Mp4Writer};

#[cfg(any(test, target_os = "linux"))]
fn validate_format(p: &VideoProfile, tracks: usize) -> Result<(), PlatformVideoError> {
    p.validate()
        .map_err(|e| PlatformVideoError::Unavailable(e.to_string()))?;
    let supported = matches!(
        (p.container, p.codec, p.audio),
        (
            VideoContainer::Mp4,
            VideoCodec::H264,
            None | Some(AudioCodec::Aac)
        ) | (
            VideoContainer::WebM,
            VideoCodec::Vp9,
            None | Some(AudioCodec::Opus)
        )
    );
    if !supported
        || (tracks == 0) != p.audio.is_none()
        || tracks > 2
        || !p.width.is_multiple_of(2)
        || !p.height.is_multiple_of(2)
        || p.width
            .checked_mul(p.height)
            .and_then(|n| n.checked_mul(4))
            .is_none()
    {
        return Err(PlatformVideoError::Unavailable(
            tr!(linux_video_profile_requirements).into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsupported_container_dimensions_and_audio_layout() {
        let mut p = VideoProfile {
            width: 1920,
            height: 1080,
            fps: 60,
            container: VideoContainer::Mp4,
            codec: VideoCodec::H264,
            audio: Some(AudioCodec::Aac),
        };
        assert!(validate_format(&p, 1).is_ok());
        assert!(validate_format(&p, 2).is_ok());
        assert!(validate_format(&p, 0).is_err());
        assert!(validate_format(&p, 3).is_err());
        p.audio = None;
        assert!(validate_format(&p, 0).is_ok());
        assert!(validate_format(&p, 1).is_err());
        p.container = VideoContainer::WebM;
        assert!(validate_format(&p, 0).is_err());
        p.codec = VideoCodec::Vp9;
        assert!(validate_format(&p, 0).is_ok());
        p.audio = Some(AudioCodec::Opus);
        assert!(validate_format(&p, 2).is_ok());
        p.audio = Some(AudioCodec::Aac);
        assert!(validate_format(&p, 1).is_err());
        p.container = VideoContainer::Mp4;
        p.codec = VideoCodec::H264;
        p.audio = None;
        p.width = 1919;
        assert!(validate_format(&p, 0).is_err());
    }

    #[cfg(target_os = "linux")]
    #[test]
    #[ignore = "requires GStreamer video and audio plugins"]
    fn muxes_two_audio_tracks_and_cleans_cancelled_sessions() {
        use ritsukage_frame_core::{FrameGeometry, PixelFormat};
        let dir = tempfile::tempdir().unwrap();
        let geometry = FrameGeometry {
            width: 320,
            height: 180,
            format: PixelFormat::Rgba8,
        };
        let pixels = vec![128; geometry.byte_len().unwrap()];
        let silence = vec![0.; 3200];
        for (container, codec, audio, name) in [
            (
                VideoContainer::Mp4,
                VideoCodec::H264,
                AudioCodec::Aac,
                "双轨.mp4",
            ),
            (
                VideoContainer::WebM,
                VideoCodec::Vp9,
                AudioCodec::Opus,
                "双轨.webm",
            ),
        ] {
            let profile = VideoProfile {
                container,
                codec,
                audio: Some(audio),
                width: 320,
                height: 180,
                fps: 30,
            };
            let path = dir.path().join(name);
            Mp4Writer::create_tracks(&path, profile, 2)
                .unwrap()
                .cancel();
            assert!(!path.exists());
            let mut writer = Mp4Writer::create_tracks(&path, profile, 2).unwrap();
            for frame in 0..30 {
                writer
                    .write_frame(
                        frame * 1_000_000_000 / 30,
                        (frame + 1) * 1_000_000_000 / 30,
                        geometry,
                        &pixels,
                    )
                    .unwrap();
                for track in 0..2 {
                    writer.write_audio_track(track, &silence).unwrap();
                }
            }
            writer.finish().unwrap();
            let movie = std::fs::read(path).unwrap();
            let marker = if container == VideoContainer::Mp4 {
                b"soun".as_slice()
            } else {
                b"A_OPUS".as_slice()
            };
            assert_eq!(
                movie.windows(marker.len()).filter(|s| *s == marker).count(),
                2
            );
        }
        assert_eq!(dir.path().read_dir().unwrap().count(), 2);
    }
}
