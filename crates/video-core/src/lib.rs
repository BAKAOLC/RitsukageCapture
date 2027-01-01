use ritsukage_frame_core::FrameGeometry;
use ritsukage_locale::tr;
use ritsukage_timeline_core::Timeline;
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoContainer {
    Mp4,
    WebM,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum VideoCodec {
    H264,
    Vp9,
    Av1,
    Hevc,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioCodec {
    Aac,
    Opus,
    Pcm,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct VideoProfile {
    pub container: VideoContainer,
    pub codec: VideoCodec,
    pub audio: Option<AudioCodec>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VideoCapabilities {
    pub h264: bool,
    pub aac: bool,
    pub hardware_encoder: bool,
    pub hdr: bool,
}
#[derive(Debug, Error)]
pub enum VideoError {
    #[error("{}{}", tr!(video_invalid_settings_prefix), .0)]
    InvalidProfile(String),
    #[error("{}{}", tr!(encoder_unavailable_prefix), .0)]
    EncoderUnavailable(String),
    #[error("{}", tr!(audio_video_timeline_mismatch))]
    TimelineMismatch,
}
impl VideoProfile {
    /// Average H.264 bit rate in bits/s. Quality 75 preserves the 1/8 bit
    /// per pixel per frame default. Bound throughput for system encoders.
    pub fn h264_bitrate(&self, quality: u8) -> u32 {
        let pixels_per_second = self.width as u128 * self.height as u128 * self.fps as u128;
        let q = u128::from(quality.min(100));
        let rate = pixels_per_second * (1_875 + q * q) / 60_000;
        rate.clamp(250_000, 70_000_000) as u32
    }

    pub fn validate(&self) -> Result<(), VideoError> {
        if self.width == 0 || self.height == 0 {
            return Err(VideoError::InvalidProfile(
                tr!(video_dimensions_must_be_positive).into(),
            ));
        }
        if !(1..=100).contains(&self.fps) {
            return Err(VideoError::InvalidProfile(
                tr!(video_frame_rate_out_of_range).into(),
            ));
        }
        Ok(())
    }
}
pub trait VideoSink {
    fn write_video_frame(
        &mut self,
        timestamp_ns: u64,
        geometry: FrameGeometry,
        pixels: &[u8],
    ) -> Result<(), VideoError>;
    fn finish(self: Box<Self>) -> Result<(), VideoError>;
}
pub struct TimelineSynchronizer {
    video: Timeline,
    audio_end_ns: u64,
}
impl TimelineSynchronizer {
    pub fn new(fps: u32) -> Result<Self, VideoError> {
        Timeline::new(fps)
            .map(|video| Self {
                video,
                audio_end_ns: 0,
            })
            .map_err(|e| VideoError::InvalidProfile(e.to_string()))
    }
    pub fn push_video(&mut self, timestamp_ns: u64, sequence: u64) -> Result<(), VideoError> {
        self.video
            .push(timestamp_ns, sequence)
            .map_err(|_| VideoError::TimelineMismatch)
    }
    pub fn set_audio_end(&mut self, timestamp_ns: u64) {
        self.audio_end_ns = self.audio_end_ns.max(timestamp_ns);
    }
    pub fn duration_ns(&self, stop_ns: u64) -> u64 {
        self.video
            .effective_duration_ns(stop_ns)
            .max(self.audio_end_ns)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_profile() {
        let profile = VideoProfile {
            container: VideoContainer::Mp4,
            codec: VideoCodec::H264,
            audio: Some(AudioCodec::Aac),
            width: 1920,
            height: 1080,
            fps: 60,
        };
        assert!(profile.validate().is_ok());
        assert_eq!(profile.h264_bitrate(75), 15_552_000);
        assert!(profile.h264_bitrate(25) < profile.h264_bitrate(75));
        assert!(profile.h264_bitrate(100) > profile.h264_bitrate(75));
    }
    #[test]
    fn sync_keeps_audio_tail() {
        let mut s = TimelineSynchronizer::new(30).unwrap();
        s.push_video(0, 0).unwrap();
        s.push_video(1_000_000_000, 1).unwrap();
        s.set_audio_end(1_500_000_000);
        assert_eq!(s.duration_ns(1_000_000_000), 1_500_000_000);
    }
}
