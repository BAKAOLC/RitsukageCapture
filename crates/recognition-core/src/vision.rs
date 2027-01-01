use super::*;
use std::ffi::{c_char, CStr, CString};

unsafe extern "C" {
    fn rg_vision_languages() -> *mut c_char;
    fn rg_vision_ocr(
        data: *const u8,
        width: u32,
        height: u32,
        language: *const c_char,
    ) -> *mut c_char;
    fn rg_vision_free(data: *mut c_char);
}

fn unpack<T: serde::de::DeserializeOwned>(data: *mut c_char) -> Result<T, RecognitionError> {
    if data.is_null() {
        return Err(RecognitionError::BackendUnavailable(
            tr!(macos_vision_ocr_unavailable).into(),
        ));
    }
    let bytes = unsafe { CStr::from_ptr(data).to_bytes() };
    let result =
        serde_json::from_slice(bytes).map_err(|e| RecognitionError::Process(e.to_string()));
    unsafe {
        rg_vision_free(data);
    }
    result
}
pub(super) fn capabilities() -> RecognitionCapabilities {
    let result = unpack::<Vec<String>>(unsafe { rg_vision_languages() });
    let reason = result.as_ref().err().map(ToString::to_string);
    let languages = result.unwrap_or_default();
    RecognitionCapabilities {
        available: !languages.is_empty(),
        languages,
        reason,
        backend: "vision".into(),
    }
}
pub(super) fn ocr(
    image: &image::GrayImage,
    language: Option<&str>,
) -> Result<Vec<RecognitionItem>, RecognitionError> {
    let language = CString::new(language.unwrap_or_default())
        .map_err(|e| RecognitionError::BackendUnavailable(e.to_string()))?;
    let mut items = vec![];
    for tile in tiles(image.width(), image.height(), 4096) {
        let [x, y, w, h] = tile.rect;
        let cropped;
        let data = if image.dimensions() == (w, h) {
            image.as_raw()
        } else {
            cropped = image::imageops::crop_imm(image, x, y, w, h).to_image();
            cropped.as_raw()
        };
        let recognized = unpack::<Vec<RecognitionItem>>(unsafe {
            rg_vision_ocr(data.as_ptr(), w, h, language.as_ptr())
        })?;
        for mut item in recognized {
            item.bounds[0] += x as f32;
            item.bounds[1] += y as f32;
            if tile.owns(item.bounds) {
                items.push(item);
            }
        }
    }
    Ok(items)
}
