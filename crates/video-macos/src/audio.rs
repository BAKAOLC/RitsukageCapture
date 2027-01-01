use ritsukage_audio_core::{AudioCapabilities, AudioError, AudioSource, AudioSourceStream};
use std::ffi::{c_char, c_void, CStr, CString};

unsafe extern "C" {
    fn ritsukage_macos_audio_last_error(code: *mut *const c_char) -> *const c_char;
    fn ritsukage_macos_audio_open(system: i32, device: *const c_char) -> *mut c_void;
    fn ritsukage_macos_audio_devices(
        system: i32,
        context: *mut c_void,
        callback: unsafe extern "C" fn(*mut c_void, *const c_char, *const c_char),
    );
    fn ritsukage_macos_audio_read(
        stream: *mut c_void,
        timestamp_ns: u64,
        output: *mut f32,
        sample_count: usize,
    ) -> i32;
    fn ritsukage_macos_audio_reset(stream: *mut c_void);
    fn ritsukage_macos_audio_close(stream: *mut c_void);
}

fn native_error() -> AudioError {
    let mut code = std::ptr::null();
    let message = unsafe { ritsukage_macos_audio_last_error(&mut code) };
    let description = if code.is_null() {
        unsafe { CStr::from_ptr(message) }
            .to_string_lossy()
            .into_owned()
    } else {
        match unsafe { CStr::from_ptr(code) }.to_bytes() {
            b"audio_source_disconnected" => ritsukage_locale::tr::audio_source_disconnected(),
            b"capture_stereo_pcm_unavailable" => {
                ritsukage_locale::tr::capture_stereo_pcm_unavailable()
            }
            b"captured_audio_read_failed" => ritsukage_locale::tr::captured_audio_read_failed(),
            b"microphone_usage_description_required" => {
                ritsukage_locale::tr::microphone_usage_description_required()
            }
            b"microphone_permission_timeout" => {
                ritsukage_locale::tr::microphone_permission_timeout()
            }
            b"microphone_permission_denied" => ritsukage_locale::tr::microphone_permission_denied(),
            b"microphone_unavailable" => ritsukage_locale::tr::microphone_unavailable(),
            b"microphone_input_failed" => ritsukage_locale::tr::microphone_input_failed(),
            b"microphone_output_failed" => ritsukage_locale::tr::microphone_output_failed(),
            b"microphone_start_failed" => ritsukage_locale::tr::microphone_start_failed(),
            b"system_audio_device_unavailable" => {
                ritsukage_locale::tr::system_audio_device_unavailable()
            }
            b"screen_recording_permission_timeout" => {
                ritsukage_locale::tr::screen_recording_permission_timeout()
            }
            b"system_audio_no_screen" => ritsukage_locale::tr::system_audio_no_screen(),
            b"system_audio_start_timeout" => ritsukage_locale::tr::system_audio_start_timeout(),
            b"system_audio_requires_macos_13" => {
                ritsukage_locale::tr::system_audio_requires_macos_13()
            }
            _ => ritsukage_locale::tr::audio_capture_failed(),
        }
        .to_owned()
    };
    AudioError::DeviceUnavailable(description)
}

pub fn audio_devices(source: AudioSource) -> Result<Vec<(String, String)>, AudioError> {
    unsafe extern "C" fn add(context: *mut c_void, id: *const c_char, label: *const c_char) {
        // The enumeration callback is synchronous. Copy both borrowed strings
        // while the Cocoa autorelease pool and the output vector are alive.
        let devices = unsafe { &mut *context.cast::<Vec<(String, String)>>() };
        let name = if label.is_null() {
            ritsukage_locale::tr::system_audio().to_owned()
        } else {
            unsafe { CStr::from_ptr(label) }
                .to_string_lossy()
                .into_owned()
        };
        devices.push((
            unsafe { CStr::from_ptr(id) }.to_string_lossy().into_owned(),
            name,
        ));
    }
    let mut devices = Vec::new();
    unsafe {
        ritsukage_macos_audio_devices(
            i32::from(source == AudioSource::System),
            std::ptr::from_mut(&mut devices).cast(),
            add,
        );
    }
    Ok(devices)
}

pub fn audio_capabilities() -> AudioCapabilities {
    let system = audio_devices(AudioSource::System).is_ok_and(|list| !list.is_empty());
    let microphone = audio_devices(AudioSource::Microphone).is_ok_and(|list| !list.is_empty());
    AudioCapabilities {
        system,
        microphone,
        multiple_tracks: system && microphone,
    }
}

pub struct CoreAudioStream {
    handle: *mut c_void,
    last_ns: u64,
    system: bool,
    device: CString,
}

// The handle uniquely owns a retained Objective-C instance. Its callbacks
// synchronize sample storage and are independent of the caller's thread.
unsafe impl Send for CoreAudioStream {}

impl CoreAudioStream {
    pub fn open(source: AudioSource) -> Result<Self, AudioError> {
        Self::open_device(source, None)
    }
    pub fn open_device(source: AudioSource, device: Option<&str>) -> Result<Self, AudioError> {
        let device =
            CString::new(device.unwrap_or_default()).map_err(|_| AudioError::InvalidFormat)?;
        let mut stream = Self {
            handle: std::ptr::null_mut(),
            last_ns: 0,
            system: source == AudioSource::System,
            device,
        };
        stream.reset_clock()?;
        Ok(stream)
    }
    pub fn pause(&mut self) -> Result<(), AudioError> {
        self.close();
        Ok(())
    }
    pub fn reset_clock(&mut self) -> Result<(), AudioError> {
        if self.handle.is_null() {
            self.handle =
                unsafe { ritsukage_macos_audio_open(i32::from(self.system), self.device.as_ptr()) };
            if self.handle.is_null() {
                return Err(native_error());
            }
        } else {
            unsafe { ritsukage_macos_audio_reset(self.handle) };
        }
        self.last_ns = 0;
        Ok(())
    }
}

impl AudioSourceStream for CoreAudioStream {
    fn read_samples(&mut self, timestamp_ns: u64, output: &mut [f32]) -> Result<usize, AudioError> {
        if self.handle.is_null() {
            return Ok(0);
        }
        if timestamp_ns < self.last_ns {
            return Err(AudioError::TimestampRegression);
        }
        if !output.len().is_multiple_of(2) {
            return Err(AudioError::InvalidFormat);
        }
        self.last_ns = timestamp_ns;
        if unsafe {
            ritsukage_macos_audio_read(self.handle, timestamp_ns, output.as_mut_ptr(), output.len())
        } == 0
        {
            return Err(native_error());
        }
        Ok(output.len())
    }
    fn close(&mut self) {
        if !self.handle.is_null() {
            unsafe { ritsukage_macos_audio_close(self.handle) };
            self.handle = std::ptr::null_mut();
        }
    }
}
impl Drop for CoreAudioStream {
    fn drop(&mut self) {
        self.close();
    }
}
