#[cfg(not(target_os = "macos"))]
use ritsukage_audio_core::AudioCapabilities;
use ritsukage_locale::tr;
use ritsukage_video_core::{
    AudioCodec, VideoCapabilities, VideoCodec, VideoContainer, VideoProfile,
};
use std::path::Path;
use thiserror::Error;

#[cfg(target_os = "macos")]
mod audio;
#[cfg(target_os = "macos")]
pub use audio::{audio_capabilities, audio_devices, CoreAudioStream};

#[derive(Debug, Error)]
pub enum PlatformVideoError {
    #[error("{}{}", tr!(system_encoder_unavailable_prefix), .0)]
    Unavailable(String),
    #[error("{}", tr!(media_system_permissions_missing))]
    PermissionDenied,
    #[error("{}", tr!(invalid_media_sample))]
    InvalidSample,
    #[error("{}{}", tr!(media_output_file_error_prefix), .0)]
    File(#[from] std::io::Error),
}

#[cfg(not(target_os = "macos"))]
pub fn audio_capabilities() -> AudioCapabilities {
    AudioCapabilities {
        system: false,
        microphone: false,
        multiple_tracks: false,
    }
}

#[cfg(target_os = "macos")]
pub fn video_capabilities() -> VideoCapabilities {
    let flags = unsafe { native::ritsukage_macos_encoder_flags() };
    VideoCapabilities {
        h264: flags & 1 != 0,
        hardware_encoder: flags & 2 != 0,
        aac: flags & 4 != 0,
        hdr: false,
    }
}

#[cfg(not(target_os = "macos"))]
pub fn video_capabilities() -> VideoCapabilities {
    VideoCapabilities {
        h264: false,
        aac: false,
        hardware_encoder: false,
        hdr: false,
    }
}

fn validate_profile(profile: &VideoProfile, track_count: usize) -> Result<(), PlatformVideoError> {
    profile
        .validate()
        .map_err(|error| PlatformVideoError::Unavailable(error.to_string()))?;
    if profile.container != VideoContainer::Mp4
        || profile.codec != VideoCodec::H264
        || !matches!(profile.audio, None | Some(AudioCodec::Aac))
        || (track_count == 0) != profile.audio.is_none()
        || track_count > 2
        || !profile.width.is_multiple_of(2)
        || !profile.height.is_multiple_of(2)
    {
        return Err(PlatformVideoError::Unavailable(
            tr!(macos_video_profile_requirements).into(),
        ));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
mod native {
    use std::ffi::{c_char, c_void};

    unsafe extern "C" {
        pub fn ritsukage_macos_encoder_flags() -> u32;
        pub fn ritsukage_macos_last_error(code: *mut *const c_char) -> *const c_char;
        pub fn ritsukage_macos_writer_create(
            path: *const std::ffi::c_char,
            width: u32,
            height: u32,
            fps: u32,
            bitrate: u32,
            tracks: usize,
        ) -> *mut c_void;
        pub fn ritsukage_macos_writer_write_video(
            writer: *mut c_void,
            start_ns: u64,
            end_ns: u64,
            rgba: *const u8,
            length: usize,
            bgra: i32,
        ) -> i32;
        pub fn ritsukage_macos_writer_write_audio(
            writer: *mut c_void,
            track: usize,
            samples: *const f32,
            sample_count: usize,
        ) -> i32;
        pub fn ritsukage_macos_writer_finish(writer: *mut c_void) -> i32;
        pub fn ritsukage_macos_writer_close(writer: *mut c_void);
    }
}

#[cfg(target_os = "macos")]
fn native_error() -> String {
    unsafe {
        let mut code = std::ptr::null();
        let pointer = native::ritsukage_macos_last_error(&mut code);
        if !code.is_null() {
            return match std::ffi::CStr::from_ptr(code).to_bytes() {
                b"av_writer_input_timeout" => ritsukage_locale::tr::av_writer_input_timeout(),
                b"av_writer_h264_rejected" => ritsukage_locale::tr::av_writer_h264_rejected(),
                b"stereo_pcm_description_failed" => {
                    ritsukage_locale::tr::stereo_pcm_description_failed()
                }
                b"av_writer_aac_rejected" => ritsukage_locale::tr::av_writer_aac_rejected(),
                b"invalid_video_frame" => ritsukage_locale::tr::invalid_video_frame(),
                b"av_writer_pixel_buffer_unavailable" => {
                    ritsukage_locale::tr::av_writer_pixel_buffer_unavailable()
                }
                b"pixel_buffer_lock_failed" => ritsukage_locale::tr::pixel_buffer_lock_failed(),
                b"audio_block_allocation_failed" => {
                    ritsukage_locale::tr::audio_block_allocation_failed()
                }
                b"pcm_sample_buffer_failed" => ritsukage_locale::tr::pcm_sample_buffer_failed(),
                b"av_writer_empty_track" => ritsukage_locale::tr::av_writer_empty_track(),
                b"av_writer_finish_timeout" => ritsukage_locale::tr::av_writer_finish_timeout(),
                _ => ritsukage_locale::tr::avfoundation_failed(),
            }
            .into();
        }
        if pointer.is_null() {
            return tr!(macos_avfoundation_failed).into();
        }
        std::ffi::CStr::from_ptr(pointer)
            .to_string_lossy()
            .into_owned()
    }
}

#[cfg(target_os = "macos")]
pub struct Mp4Writer {
    handle: *mut std::ffi::c_void,
    profile: VideoProfile,
    tracks: usize,
    _directory: tempfile::TempDir,
    temporary: std::path::PathBuf,
    destination: std::path::PathBuf,
}

#[cfg(target_os = "macos")]
impl Mp4Writer {
    pub fn create(path: &Path, profile: VideoProfile) -> Result<Self, PlatformVideoError> {
        Self::create_tracks(path, profile, usize::from(profile.audio.is_some()))
    }

    pub fn create_tracks(
        path: &Path,
        profile: VideoProfile,
        track_count: usize,
    ) -> Result<Self, PlatformVideoError> {
        Self::create_tracks_with_quality(path, profile, track_count, 75)
    }

    pub fn create_tracks_with_quality(
        path: &Path,
        profile: VideoProfile,
        track_count: usize,
        quality: u8,
    ) -> Result<Self, PlatformVideoError> {
        validate_profile(&profile, track_count)?;
        let destination = std::path::absolute(path)?;
        if destination.try_exists()? {
            return Err(PlatformVideoError::Unavailable(
                tr!(destination_file_exists).into(),
            ));
        }
        // AVAssetWriter requires a new file. Use a private sibling directory
        // so a cancelled or failed session never leaves a partial destination.
        let directory = tempfile::Builder::new().prefix(".record-").tempdir_in(
            destination
                .parent()
                .ok_or(PlatformVideoError::InvalidSample)?,
        )?;
        let temporary = directory.path().join("capture.mp4");
        let path = std::ffi::CString::new(temporary.as_os_str().as_encoded_bytes())
            .map_err(|_| PlatformVideoError::Unavailable(tr!(output_path_contains_nul).into()))?;
        let handle = unsafe {
            native::ritsukage_macos_writer_create(
                path.as_ptr(),
                profile.width,
                profile.height,
                profile.fps,
                profile.h264_bitrate(quality),
                track_count,
            )
        };
        if handle.is_null() {
            return Err(PlatformVideoError::Unavailable(native_error()));
        }
        Ok(Self {
            handle,
            profile,
            tracks: track_count,
            _directory: directory,
            temporary,
            destination,
        })
    }

    pub fn write_frame(
        &mut self,
        start_ns: u64,
        end_ns: u64,
        geometry: ritsukage_frame_core::FrameGeometry,
        pixels: &[u8],
    ) -> Result<(), PlatformVideoError> {
        if end_ns <= start_ns
            || geometry.width != self.profile.width
            || geometry.height != self.profile.height
            || geometry.byte_len().ok() != Some(pixels.len())
        {
            return Err(PlatformVideoError::InvalidSample);
        }
        let ok = unsafe {
            native::ritsukage_macos_writer_write_video(
                self.handle,
                start_ns,
                end_ns,
                pixels.as_ptr(),
                pixels.len(),
                i32::from(geometry.format == ritsukage_frame_core::PixelFormat::Bgra8),
            )
        };
        if ok == 0 {
            return Err(PlatformVideoError::Unavailable(native_error()));
        }
        Ok(())
    }

    pub fn write_audio(&mut self, pcm: &[f32]) -> Result<(), PlatformVideoError> {
        self.write_audio_track(0, pcm)
    }

    pub fn write_audio_track(
        &mut self,
        track: usize,
        pcm: &[f32],
    ) -> Result<(), PlatformVideoError> {
        if track >= self.tracks || pcm.is_empty() || !pcm.len().is_multiple_of(2) {
            return Err(PlatformVideoError::InvalidSample);
        }
        let ok = unsafe {
            native::ritsukage_macos_writer_write_audio(self.handle, track, pcm.as_ptr(), pcm.len())
        };
        if ok == 0 {
            return Err(PlatformVideoError::Unavailable(native_error()));
        }
        Ok(())
    }

    pub fn finish(self) -> Result<(), PlatformVideoError> {
        let ok = unsafe { native::ritsukage_macos_writer_finish(self.handle) };
        if ok == 0 {
            return Err(PlatformVideoError::Unavailable(native_error()));
        }
        tempfile::TempPath::try_from_path(&self.temporary)?
            .persist_noclobber(&self.destination)
            .map_err(|error| error.error)?;
        Ok(())
    }

    pub fn cancel(self) {
        drop(self);
    }
}

#[cfg(target_os = "macos")]
impl Drop for Mp4Writer {
    fn drop(&mut self) {
        unsafe { native::ritsukage_macos_writer_close(self.handle) };
    }
}

#[cfg(not(target_os = "macos"))]
pub struct Mp4Writer;

#[cfg(not(target_os = "macos"))]
impl Mp4Writer {
    pub fn create(_: &Path, _: VideoProfile) -> Result<Self, PlatformVideoError> {
        Err(PlatformVideoError::Unavailable(
            tr!(videotoolbox_avfoundation_macos_only).into(),
        ))
    }

    pub fn create_tracks(_: &Path, _: VideoProfile, _: usize) -> Result<Self, PlatformVideoError> {
        Err(PlatformVideoError::Unavailable(
            tr!(videotoolbox_avfoundation_macos_only).into(),
        ))
    }

    pub fn create_tracks_with_quality(
        path: &Path,
        profile: VideoProfile,
        tracks: usize,
        _: u8,
    ) -> Result<Self, PlatformVideoError> {
        Self::create_tracks(path, profile, tracks)
    }

    pub fn write_frame(
        &mut self,
        _: u64,
        _: u64,
        _: ritsukage_frame_core::FrameGeometry,
        _: &[u8],
    ) -> Result<(), PlatformVideoError> {
        Err(PlatformVideoError::Unavailable(
            tr!(videotoolbox_avfoundation_macos_only).into(),
        ))
    }

    pub fn write_audio(&mut self, _: &[f32]) -> Result<(), PlatformVideoError> {
        Err(PlatformVideoError::Unavailable(
            tr!(core_audio_macos_only).into(),
        ))
    }

    pub fn write_audio_track(&mut self, _: usize, _: &[f32]) -> Result<(), PlatformVideoError> {
        Err(PlatformVideoError::Unavailable(
            tr!(core_audio_macos_only).into(),
        ))
    }

    pub fn finish(self) -> Result<(), PlatformVideoError> {
        Err(PlatformVideoError::Unavailable(
            tr!(videotoolbox_avfoundation_macos_only).into(),
        ))
    }
}

pub fn validate_system_profile(profile: &VideoProfile) -> Result<(), PlatformVideoError> {
    validate_profile(profile, usize::from(profile.audio.is_some()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn profile() -> VideoProfile {
        VideoProfile {
            container: VideoContainer::Mp4,
            codec: VideoCodec::H264,
            audio: Some(AudioCodec::Aac),
            width: 320,
            height: 180,
            fps: 30,
        }
    }

    #[test]
    fn validates_audio_track_count() {
        assert!(validate_profile(&profile(), 2).is_ok());
        assert!(validate_profile(&profile(), 3).is_err());
        assert!(validate_profile(&profile(), 0).is_err());
        assert!(validate_profile(
            &VideoProfile {
                audio: None,
                ..profile()
            },
            0
        )
        .is_ok());
    }

    #[cfg(target_os = "macos")]
    #[test]
    #[ignore = "requires AVFoundation H.264 and AAC encoders"]
    fn publishes_two_audio_tracks_without_a_partial_destination() {
        use ritsukage_frame_core::{FrameGeometry, PixelFormat};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("双轨.mp4");
        let geometry = FrameGeometry {
            width: 320,
            height: 180,
            format: PixelFormat::Rgba8,
        };
        let pixels = vec![128; geometry.byte_len().unwrap()];
        let silence = vec![0.; 3200];
        Mp4Writer::create_tracks(&path, profile(), 2)
            .unwrap()
            .cancel();
        assert_eq!(dir.path().read_dir().unwrap().count(), 0);
        let mut writer = Mp4Writer::create_tracks(&path, profile(), 2).unwrap();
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
        assert!(!path.exists());
        writer.finish().unwrap();
        let movie = std::fs::read(&path).unwrap();
        assert_eq!(movie.windows(4).filter(|s| *s == b"soun").count(), 2);
        assert!(Mp4Writer::create_tracks(&path, profile(), 2).is_err());
    }
}
