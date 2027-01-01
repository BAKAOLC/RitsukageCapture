use super::*;
use ritsukage_locale::tr;
use std::{
    cell::RefCell,
    ffi::{c_char, c_void, CStr},
    sync::mpsc::RecvTimeoutError,
    time::Instant,
};

#[repr(C)]
struct NativeWindow {
    id: u32,
    pid: u32,
    x: i32,
    y: i32,
    width: u32,
    height: u32,
    owner: *const c_char,
    title: *const c_char,
    focused: bool,
}

#[repr(C)]
#[derive(Default, Clone, Copy)]
struct ControlBounds {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

unsafe extern "C" {
    fn pthread_main_np() -> std::ffi::c_int;
    fn rg_screen_access() -> bool;
    fn rg_controls_access(prompt: bool) -> bool;
    fn rg_controls_at(pid: i32, x: f32, y: f32, out: *mut ControlBounds, capacity: usize) -> usize;
    fn rg_window_catalog(
        context: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, *const NativeWindow),
    ) -> bool;
    fn rg_window_open(id: u32, width: u32, height: u32, fps: u32, cursor: bool) -> *mut c_void;
    fn rg_window_read(
        handle: *mut c_void,
        output: *mut u8,
        x: u32,
        y: u32,
        width: u32,
        height: u32,
        timeout: f64,
    ) -> i32;
    fn rg_window_close(handle: *mut c_void);
    fn rg_hdr_supported() -> bool;
    fn rg_pointer(x: *mut i32, y: *mut i32) -> bool;
    fn rg_finder_selection(
        context: *mut c_void,
        append: unsafe extern "C" fn(*mut c_void, *const std::ffi::c_char),
    ) -> bool;
}

pub fn controls_access(prompt: bool) -> bool {
    unsafe { rg_controls_access(prompt) }
}

/// Return the hit element followed by its ancestors in desktop points.
pub fn controls_at(pid: u32, x: f32, y: f32) -> Vec<[i32; 4]> {
    let mut boxes = [ControlBounds::default(); 64];
    let len = unsafe { rg_controls_at(pid as i32, x, y, boxes.as_mut_ptr(), boxes.len()) };
    boxes[..len]
        .iter()
        .map(|b| [b.x, b.y, b.width, b.height])
        .collect()
}

// Only an actual capture request may open the system permission prompt.
pub(super) fn request_screen_access() -> Result<(), CaptureError> {
    if unsafe { rg_screen_access() } {
        Ok(())
    } else {
        Err(error(tr!(macos_screen_recording_permission_required)))
    }
}

pub fn window_details() -> Result<Vec<WindowInfo>, CaptureError> {
    unsafe extern "C" fn append(context: *mut c_void, window: *const NativeWindow) {
        // The native callback is synchronous. Copy strings before the pool drains.
        let windows = unsafe { &mut *context.cast::<Vec<WindowInfo>>() };
        let w = unsafe { &*window };
        windows.push(WindowInfo {
            id: w.id,
            pid: w.pid,
            app_name: unsafe { CStr::from_ptr(w.owner) }
                .to_string_lossy()
                .into_owned(),
            title: unsafe { CStr::from_ptr(w.title) }
                .to_string_lossy()
                .into_owned(),
            x: w.x,
            y: w.y,
            width: w.width,
            height: w.height,
            minimized: false,
            maximized: false,
            focused: w.focused,
        });
    }
    let mut windows: Vec<WindowInfo> = Vec::new();
    if !unsafe { rg_window_catalog((&raw mut windows).cast(), append) } {
        return Err(error(tr!(capture_window_list_read_failed)));
    }
    let displays: Vec<_> = Monitor::all()
        .map_err(error)?
        .iter()
        .filter_map(|m| Bounds::screen(m).ok())
        .collect();
    for w in &mut windows {
        let bounds = Bounds {
            x: w.x,
            y: w.y,
            width: w.width,
            height: w.height,
        };
        w.maximized = displays.iter().any(|&m| m.intersection(bounds) == Some(m));
    }
    Ok(windows)
}

pub(super) fn is_main_thread() -> bool {
    unsafe { pthread_main_np() == 1 }
}

pub(super) fn hdr_supported() -> bool {
    unsafe { rg_hdr_supported() }
}

/// Read Finder's active selection in process, preserving newlines in filenames.
pub fn selected_files() -> Result<Vec<std::path::PathBuf>, String> {
    use std::{ffi::OsStr, os::unix::ffi::OsStrExt, path::PathBuf};
    unsafe extern "C" fn append(context: *mut c_void, path: *const c_char) {
        let paths = unsafe { &mut *context.cast::<Vec<PathBuf>>() };
        let bytes = unsafe { CStr::from_ptr(path) }.to_bytes();
        paths.push(OsStr::from_bytes(bytes).into());
    }
    let mut paths = Vec::new();
    if unsafe { rg_finder_selection((&raw mut paths).cast(), append) } {
        Ok(paths)
    } else {
        Err(tr!(finder_selection_permission_required).into())
    }
}

pub(super) fn cursor_position() -> Result<(i32, i32), CaptureError> {
    let (mut x, mut y) = (0, 0);
    if unsafe { rg_pointer(&mut x, &mut y) } {
        Ok((x, y))
    } else {
        Err(error(tr!(pointer_position_unavailable)))
    }
}

pub(super) fn snapshot(
    source: &Source,
    region: Option<[u32; 4]>,
    cursor: bool,
) -> Result<Frame, CaptureError> {
    let buffers = FrameBufferPool::new(0);
    let stream = Stream::open(source, region, cursor, 30, &buffers)?;
    stream
        .next(source, region, Duration::from_secs(5), &buffers)?
        .ok_or_else(|| error(tr!(macos_capture_no_frames)))
}

pub(super) enum Stream {
    Display(Display),
    Desktop {
        displays: Vec<Display>,
        bounds: Bounds,
    },
    Window(WindowStream),
}

impl Stream {
    pub(super) fn open(
        source: &Source,
        region: Option<[u32; 4]>,
        cursor: bool,
        fps: u32,
        buffers: &FrameBufferPool,
    ) -> Result<Self, CaptureError> {
        let bounds = source.bounds()?;
        let crop = bounds.crop(region)?;
        request_screen_access()?;
        match source {
            Source::Screen(m) => Ok(Self::Display(Display::new(
                m,
                crop.relative_to(bounds),
                cursor,
                fps,
                buffers,
                false,
                (0, 0),
            )?)),
            Source::Window(w) => {
                // Use the display covering most of the window, as in CaptureHelper.
                let scale = Monitor::all()
                    .map_err(error)?
                    .into_iter()
                    .filter_map(|monitor| {
                        let area = Bounds::screen(&monitor).ok()?.intersection(bounds)?;
                        Some((u64::from(area.width) * u64::from(area.height), monitor))
                    })
                    .max_by_key(|(area, _)| *area)
                    .and_then(|(_, m)| m.scale_factor().ok())
                    .unwrap_or(1.0);
                let px = |v: u32| (v as f32 * scale).ceil() as u32;
                let [x, y, width, height] = crop.relative_to(bounds);
                let dimensions = (px(bounds.width), px(bounds.height));
                check_size(dimensions.0, dimensions.1)?;
                // ScreenCaptureKit standalone windows include off-screen and occluded content.
                let handle =
                    unsafe { rg_window_open(w.id, dimensions.0, dimensions.1, fps.max(1), cursor) };
                if handle.is_null() {
                    return Err(error(tr!(screen_capture_kit_window_inaccessible)));
                }
                Ok(Self::Window(WindowStream {
                    handle,
                    region: [px(x), px(y), px(x + width) - px(x), px(y + height) - px(y)],
                }))
            }
            Source::Desktop(_) => {
                // CG desktop coordinates are points. The same logical scale for
                // every plane avoids clipping when mixing Retina and 1x displays.
                let mut displays = vec![];
                for monitor in Monitor::all().map_err(error)? {
                    let area = Bounds::screen(&monitor)?;
                    let Some(part) = area.intersection(crop) else {
                        continue;
                    };
                    let [dx, dy, ..] = part.relative_to(crop);
                    displays.push(Display::new(
                        &monitor,
                        part.relative_to(area),
                        cursor,
                        fps,
                        buffers,
                        true,
                        (dx, dy),
                    )?);
                }
                if displays.is_empty() {
                    return Err(error(tr!(capture_display_disconnected)));
                }
                if displays.len() == 1 && displays[0].size == (crop.width, crop.height) {
                    return Ok(Self::Display(displays.remove(0)));
                }
                Ok(Self::Desktop {
                    displays,
                    bounds: crop,
                })
            }
        }
    }

    pub(super) fn next(
        &self,
        _: &Source,
        _: Option<[u32; 4]>,
        timeout: Duration,
        buffers: &FrameBufferPool,
    ) -> Result<Option<Frame>, CaptureError> {
        match self {
            Self::Display(stream) => stream.read(timeout),
            Self::Window(stream) => stream.read(timeout, buffers),
            Self::Desktop { displays, bounds } => {
                let start = Instant::now();
                let mut changed = false;
                for display in displays {
                    if let Some(frame) = display.read(timeout.saturating_sub(start.elapsed()))? {
                        if let Some(old) = display.last.replace(Some(frame)) {
                            buffers.recycle(old.raw);
                        }
                        changed = true;
                    }
                    if display.last.borrow().is_none() {
                        return Ok(None);
                    }
                }
                if !changed {
                    return Ok(None);
                }
                let len = bounds.width as usize * bounds.height as usize * 4;
                let mut pixels = buffers.take(len);
                pixels.resize(len, 0);
                for display in displays {
                    let last = display.last.borrow();
                    let frame = last.as_ref().unwrap();
                    let (dx, dy) = display.offset;
                    let (width, height) = display.size;
                    let resized;
                    let raw = if (frame.width, frame.height) == display.size {
                        &frame.raw[..]
                    } else {
                        let image = xcap::image::ImageBuffer::<xcap::image::Rgba<u8>, _>::from_raw(
                            frame.width,
                            frame.height,
                            &frame.raw[..],
                        )
                        .ok_or_else(|| error(tr!(capture_display_frame_size_changed)))?;
                        resized = xcap::image::imageops::resize(
                            &image,
                            width,
                            height,
                            xcap::image::imageops::FilterType::Triangle,
                        );
                        resized.as_raw().as_slice()
                    };
                    for (row, src) in raw.chunks_exact(width as usize * 4).enumerate() {
                        let offset =
                            ((dy as usize + row) * bounds.width as usize + dx as usize) * 4;
                        pixels[offset..offset + src.len()].copy_from_slice(src);
                    }
                }
                Ok(Some(Frame::new(bounds.width, bounds.height, pixels)))
            }
        }
    }
}

pub(super) struct Display {
    recorder: xcap::VideoRecorder,
    rx: xcap::FrameReceiver,
    size: (u32, u32),
    offset: (u32, u32),
    last: RefCell<Option<Frame>>,
}

impl Display {
    fn new(
        m: &Monitor,
        [x, y, width, height]: [u32; 4],
        cursor: bool,
        fps: u32,
        buffers: &FrameBufferPool,
        logical: bool,
        offset: (u32, u32),
    ) -> Result<Self, CaptureError> {
        let options = xcap::VideoRecorderOptions::default()
            .fps(fps)
            .channel_capacity(1)
            .buffer_pool(buffers.clone())
            .captures_cursor(cursor)
            .excludes_own_windows(true)
            .output_size(if logical {
                xcap::OutputSize::Logical
            } else {
                xcap::OutputSize::Native
            })
            .region(xcap::CaptureRegion {
                x,
                y,
                width,
                height,
            });
        let (recorder, rx) = m.video_recorder_with_options(options).map_err(error)?;
        recorder.start().map_err(error)?;
        Ok(Self {
            recorder,
            rx,
            size: (width, height),
            offset,
            last: RefCell::default(),
        })
    }
    fn read(&self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
        match self.rx.recv_timeout(timeout) {
            Ok(frame) => Ok(Some(frame)),
            Err(RecvTimeoutError::Timeout) => Ok(None),
            Err(e) => Err(error(e)),
        }
    }
}
impl Drop for Display {
    fn drop(&mut self) {
        let _ = self.recorder.stop();
    }
}

pub(super) struct WindowStream {
    handle: *mut c_void,
    region: [u32; 4],
}
impl WindowStream {
    fn read(
        &self,
        timeout: Duration,
        buffers: &FrameBufferPool,
    ) -> Result<Option<Frame>, CaptureError> {
        let [x, y, width, height] = self.region;
        let len = width as usize * height as usize * 4;
        let mut pixels = buffers.take(len);
        // rg_window_read returns 1 only after writing every requested RGBA row.
        match unsafe {
            rg_window_read(
                self.handle,
                pixels.as_mut_ptr(),
                x,
                y,
                width,
                height,
                timeout.as_secs_f64(),
            )
        } {
            1 => {
                unsafe {
                    pixels.set_len(len);
                }
                Ok(Some(Frame::new(width, height, pixels)))
            }
            0 => {
                buffers.recycle(pixels);
                Ok(None)
            }
            -2 => Err(CaptureError::SourceClosed),
            _ => Err(error(tr!(capture_window_closed_or_sharing_stopped))),
        }
    }
}
impl Drop for WindowStream {
    fn drop(&mut self) {
        unsafe {
            rg_window_close(self.handle);
        }
    }
}
