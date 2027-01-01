use ritsukage_video_core::{AudioCodec, VideoCodec, VideoContainer, VideoProfile};
#[test]
fn validates_standard_mp4_profile() {
    let profile = VideoProfile {
        container: VideoContainer::Mp4,
        codec: VideoCodec::H264,
        audio: Some(AudioCodec::Aac),
        width: 1920,
        height: 1080,
        fps: 60,
    };
    profile.validate().unwrap();
}
