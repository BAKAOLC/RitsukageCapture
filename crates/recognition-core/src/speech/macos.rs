use std::{
    ffi::{c_char, c_void, CStr, CString},
    sync::atomic::{AtomicBool, Ordering},
};

unsafe extern "C" {
    fn rg_speech_voices() -> *mut c_char;
    fn rg_vision_free(data: *mut c_char);
    fn rg_speech_begin(voice: *const c_char, text: *const c_char) -> *mut c_void;
    fn rg_speech_playing(handle: *mut c_void) -> bool;
    fn rg_speech_end(handle: *mut c_void);
}

pub(super) struct Engine(Vec<(String, String)>);

impl Engine {
    pub(super) fn open() -> Option<Self> {
        let list = unsafe { rg_speech_voices() };
        if list.is_null() {
            return None;
        }
        let items = serde_json::from_slice(unsafe { CStr::from_ptr(list) }.to_bytes());
        unsafe {
            rg_vision_free(list);
        }
        items.ok().map(Self)
    }

    pub(super) fn languages(&self) -> Vec<String> {
        self.0.iter().map(|(_, lang)| lang.clone()).collect()
    }

    pub(super) fn play(&mut self, voice: usize, text: &str, cancel: &AtomicBool) -> bool {
        let (Ok(id), Ok(text)) = (CString::new(self.0[voice].0.as_str()), CString::new(text))
        else {
            return false;
        };
        unsafe {
            let speaker = rg_speech_begin(id.as_ptr(), text.as_ptr());
            if speaker.is_null() {
                return false;
            }
            while !cancel.load(Ordering::Acquire) && rg_speech_playing(speaker) {}
            rg_speech_end(speaker);
        }
        true
    }
}
