use super::{CameraDevice, Latest};
use anyhow::{bail, Result};
use ritsukage_locale::tr;
use std::{
    ffi::{c_char, c_void, CStr, CString},
    sync::Arc,
};

unsafe extern "C" {
    fn rc_camera_list(
        context: *mut c_void,
        visit: extern "C" fn(*mut c_void, *const c_char, *const c_char),
    );
    fn rc_camera_open(
        id: *const c_char,
        context: *const c_void,
        frame: extern "C" fn(*const c_void, *const u8, usize, u32, u32, i32),
        error: *mut c_char,
        capacity: usize,
    ) -> *mut c_void;
    fn rc_camera_close(handle: *mut c_void);
}

pub(super) fn list_devices() -> Result<Vec<CameraDevice>> {
    extern "C" fn visit(context: *mut c_void, id: *const c_char, name: *const c_char) {
        unsafe {
            let devices = &mut *context.cast::<Vec<CameraDevice>>();
            devices.push(CameraDevice {
                id: CStr::from_ptr(id).to_string_lossy().into_owned(),
                name: CStr::from_ptr(name).to_string_lossy().into_owned(),
            });
        }
    }
    let mut devices: Vec<CameraDevice> = Vec::new();
    unsafe { rc_camera_list(std::ptr::from_mut(&mut devices).cast(), visit) };
    Ok(devices)
}

extern "C" fn publish(
    context: *const c_void,
    pixels: *const u8,
    len: usize,
    width: u32,
    height: u32,
    stride: i32,
) {
    unsafe {
        let latest = &*context.cast::<Latest>();
        if let Err(error) = latest.publish(
            std::slice::from_raw_parts(pixels, len),
            width,
            height,
            stride,
        ) {
            latest.fail(error);
        }
    }
}

pub(super) struct Stream {
    handle: *mut c_void,
    _latest: Arc<Latest>,
}

impl Stream {
    pub(super) fn open(id: &str, latest: Arc<Latest>) -> Result<Self> {
        let id = CString::new(id)?;
        let mut message = [0; 512];
        unsafe {
            let handle = rc_camera_open(
                id.as_ptr(),
                Arc::as_ptr(&latest).cast(),
                publish,
                message.as_mut_ptr(),
                message.len(),
            );
            if handle.is_null() {
                let message = CStr::from_ptr(message.as_ptr()).to_string_lossy();
                let reason = match message.as_ref() {
                    "camera.missing" => {
                        tr!(camera_not_found)
                    }
                    "camera.usage-description" => tr!(camera_usage_description_required),
                    "camera.permission-timeout" => tr!(camera_permission_timeout),
                    "camera.permission-denied" => tr!(camera_allow_access_in_settings),
                    "camera.input-creation" => {
                        tr!(camera_input_creation_failed)
                    }
                    "camera.input" => tr!(camera_add_input_failed),
                    "camera.output" => tr!(camera_add_output_failed),
                    "camera.start" => tr!(could_not_start_the_camera),
                    // AVFoundation may provide a detailed, localized NSError.
                    other => other,
                };
                bail!("{}", reason);
            }
            Ok(Self {
                handle,
                _latest: latest,
            })
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        unsafe { rc_camera_close(self.handle) }
    }
}
