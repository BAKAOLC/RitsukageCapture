use ritsukage_audio_core::AudioCapabilities;
use ritsukage_locale::tr;
use ritsukage_video_core::{
    AudioCodec, VideoCapabilities, VideoCodec, VideoContainer, VideoProfile,
};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformVideoError {
    #[error("{}{}", tr!(system_encoder_unavailable_prefix), .0)]
    Unavailable(String),
    #[error("{}", tr!(media_system_permissions_missing))]
    PermissionDenied,
    #[error("{}{}", tr!(windows_output_file_error_prefix), .0)]
    File(#[from] std::io::Error),
    #[cfg(windows)]
    #[error("{}{}", tr!(windows_media_service_error_prefix), .0)]
    Windows(#[from] windows::core::Error),
    #[error("{}", tr!(media_invalid_timestamp_or_frame_format))]
    InvalidSample,
}

#[cfg(windows)]
mod mf;
#[cfg(windows)]
mod nv12;
#[cfg(windows)]
mod wasapi;
#[cfg(windows)]
pub use mf::{hdr_available, video_capabilities, Mp4Writer};
#[cfg(windows)]
pub use wasapi::{audio_capabilities, audio_devices, WasapiStream};

#[cfg(not(windows))]
pub fn hdr_available() -> bool {
    false
}
#[cfg(not(windows))]
pub fn video_capabilities() -> VideoCapabilities {
    VideoCapabilities {
        h264: false,
        aac: false,
        hardware_encoder: false,
        hdr: false,
    }
}
#[cfg(not(windows))]
pub fn audio_capabilities() -> AudioCapabilities {
    AudioCapabilities {
        system: false,
        microphone: false,
        multiple_tracks: false,
    }
}

fn validate_format(p: &VideoProfile) -> Result<(), PlatformVideoError> {
    p.validate()
        .map_err(|e| PlatformVideoError::Unavailable(e.to_string()))?;
    if p.container != VideoContainer::Mp4
        || !matches!(p.codec, VideoCodec::H264 | VideoCodec::Hevc)
        || !matches!(p.audio, None | Some(AudioCodec::Aac))
        || !p.width.is_multiple_of(2)
        || !p.height.is_multiple_of(2)
        || p.width
            .checked_mul(p.height)
            .and_then(|n| n.checked_mul(4))
            .is_none()
    {
        return Err(PlatformVideoError::Unavailable(
            tr!(windows_video_profile_requirements).into(),
        ));
    }
    Ok(())
}
pub fn validate_system_profile(profile: &VideoProfile) -> Result<(), PlatformVideoError> {
    validate_format(profile)?;
    #[cfg(windows)]
    let supported = mf::profile_available(profile);
    #[cfg(not(windows))]
    let supported = false;
    if !supported {
        return Err(PlatformVideoError::Unavailable(
            if profile.codec == VideoCodec::Hevc {
                tr!(windows_hevc_or_aac_encoder_missing)
            } else {
                tr!(windows_h264_or_aac_encoder_missing)
            }
            .into(),
        ));
    }
    Ok(())
}

#[cfg(windows)]
struct Apartment {
    initialized: bool,
    _thread: std::marker::PhantomData<std::rc::Rc<()>>,
}
#[cfg(windows)]
impl Apartment {
    fn new() -> windows::core::Result<Self> {
        use windows::Win32::System::Com::*;
        // On the GUI thread the shell may already own a single-threaded
        // apartment. Enumerating audio devices must leave that apartment intact.
        let result = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let initialized = result != windows::Win32::Foundation::RPC_E_CHANGED_MODE;
        if initialized {
            result.ok()?;
        }
        Ok(Self {
            initialized,
            _thread: std::marker::PhantomData,
        })
    }
}
#[cfg(windows)]
impl Drop for Apartment {
    fn drop(&mut self) {
        if self.initialized {
            unsafe { windows::Win32::System::Com::CoUninitialize() }
        }
    }
}
