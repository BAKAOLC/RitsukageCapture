use crate::DocumentError;
use image::RgbaImage;
use ritsukage_locale::tr;
use std::ffi::{c_char, CString};

unsafe extern "C" {
    fn rc_print_rgba(pixels: *const u8, width: u32, height: u32, title: *const c_char) -> i32;
}

pub(super) fn show_dialog(image: &RgbaImage, title: &str) -> Result<bool, DocumentError> {
    let title = CString::new(title).map_err(|e| DocumentError::Print(e.to_string()))?;
    let result = unsafe {
        rc_print_rgba(
            image.as_ptr(),
            image.width(),
            image.height(),
            title.as_ptr(),
        )
    };
    match result {
        0 => Ok(false),
        1 => Ok(true),
        _ => Err(DocumentError::Print(
            tr!(print_system_job_creation_failed).into(),
        )),
    }
}
