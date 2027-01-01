use super::Info;
use anyhow::{ensure, Result};
use ritsukage_locale::tr;
use std::{
    ffi::{c_char, c_void, CString},
    os::unix::ffi::OsStrExt,
    path::Path,
};
type Handle = *mut c_void;
unsafe extern "C" {
    fn rg_review_dimensions(path: *const c_char, width: *mut u32, height: *mut u32);
    fn rg_review_open(path: *const c_char, index: i32, ns: u64, info: *mut u64) -> Handle;
    fn rg_review_seek(ctx: Handle, ns: u64) -> i32;
    fn rg_review_close(ctx: Handle);
    fn rg_speaker_open() -> Handle;
    fn rg_speaker_ready(ctx: Handle) -> i32;
    fn rg_speaker_push(ctx: Handle, data: *const f32, frames: u32) -> i32;
    fn rg_speaker_close(ctx: Handle);
    fn rg_review_video(
        ctx: Handle,
        dest: *mut u8,
        w: usize,
        h: usize,
        pts: *mut i64,
        duration: *mut i64,
    ) -> i32;
    fn rg_review_audio(
        ctx: Handle,
        vec: *mut c_void,
        reserve: unsafe extern "C" fn(*mut c_void, usize) -> *mut c_void,
        pts: *mut i64,
    ) -> i32;
}

pub(super) fn video_dimensions(path: &Path) -> Option<(u32, u32)> {
    let file = CString::new(path.as_os_str().as_bytes()).ok()?;
    let (mut width, mut height) = (0, 0);
    unsafe { rg_review_dimensions(file.as_ptr(), &mut width, &mut height) };
    Some((width, height))
}

struct Stream(Handle);
impl Drop for Stream {
    fn drop(&mut self) {
        unsafe {
            rg_review_close(self.0);
        }
    }
}
impl Stream {
    fn open(path: &Path, index: i32, ns: u64) -> Result<(Self, [u64; 5])> {
        let file = CString::new(path.as_os_str().as_bytes())?;
        let mut info = [0; 5];
        let handle = unsafe { rg_review_open(file.as_ptr(), index, ns, info.as_mut_ptr()) };
        ensure!(!handle.is_null(), tr!(avfoundation_track_decode_failed));
        Ok((Self(handle), info))
    }
}
pub(crate) struct Video(Stream, Info);
impl Video {
    pub fn open(path: &Path) -> Result<(Self, Info)> {
        let (stream, [w, h, rate, duration_ms, tracks]) = Stream::open(path, -1, 0)?;
        let info = Info {
            width: w as u32,
            height: h as u32,
            fps: if rate == 0 { 30 } else { rate.min(100) as u32 },
            duration_ms,
            tracks: tracks as usize,
        };
        Ok((Self(stream, info), info))
    }
    pub fn seek(&mut self, ns: u64) -> Result<()> {
        ensure!(
            unsafe { rg_review_seek(self.0 .0, ns) } != 0,
            tr!(video_frame_seek_failed)
        );
        Ok(())
    }
    pub fn next(&mut self, pixels: &mut Vec<u8>) -> Result<Option<(u64, u64)>> {
        let (w, h) = (self.1.width as usize, self.1.height as usize);
        pixels.resize(w * h * 4, 0);
        let (mut t, mut duration) = (0, 0);
        let status =
            unsafe { rg_review_video(self.0 .0, pixels.as_mut_ptr(), w, h, &mut t, &mut duration) };
        ensure!(status >= 0, tr!(avfoundation_video_decode_failed));
        Ok((status == 1).then_some((t.max(0) as u64, duration.max(0) as u64)))
    }
}
pub(crate) struct Audio(Stream);
impl Audio {
    pub fn open(path: &Path, index: usize, ns: u64) -> Result<Self> {
        Ok(Self(Stream::open(path, index as i32, ns)?.0))
    }
    pub fn next(&mut self, samples: &mut Vec<f32>) -> Result<Option<i64>> {
        unsafe extern "C" fn reserve(ptr: *mut c_void, count: usize) -> *mut c_void {
            let samples = unsafe { &mut *ptr.cast::<Vec<f32>>() };
            samples.resize(count, 0.);
            samples.as_mut_ptr().cast()
        }
        let mut t = 0;
        let status = unsafe {
            rg_review_audio(
                self.0 .0,
                std::ptr::from_mut(samples).cast(),
                reserve,
                &mut t,
            )
        };
        ensure!(status >= 0, tr!(avfoundation_audio_decode_failed));
        Ok((status == 1).then_some(t))
    }
}

pub(crate) struct Speaker(Handle);

impl Speaker {
    pub fn open() -> Result<Self> {
        let handle = unsafe { rg_speaker_open() };
        ensure!(!handle.is_null(), tr!(playback_audio_device_open_failed));
        Ok(Self(handle))
    }

    pub fn ready(&self) -> Result<bool> {
        let status = unsafe { rg_speaker_ready(self.0) };
        ensure!(status >= 0, tr!(playback_audio_device_unavailable));
        Ok(status != 0)
    }

    pub fn submit(&mut self, samples: &[f32]) -> Result<()> {
        ensure!(
            unsafe { rg_speaker_push(self.0, samples.as_ptr(), (samples.len() / 2) as u32) } != 0,
            tr!(playback_audio_device_unavailable)
        );
        Ok(())
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        unsafe { rg_speaker_close(self.0) };
    }
}
