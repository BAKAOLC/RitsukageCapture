#[cfg(not(target_os = "linux"))]
use crate::selection::scroll_hdr;
use eframe::egui;
use ritsukage_capture_core::{
    AutomaticScrollController, AutomaticScrollInput, AutomaticScrollInputResult,
    AutomaticScrollState, ScrollAxis, ScrollCapture, ScrollOptions, ScrollStatus,
};
use ritsukage_desktop::{LiveSource, Target};
use ritsukage_recognition_core::recognize_image_with_language;
use ritsukage_settings_core::Settings;
use std::{
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, SyncSender},
        Arc,
    },
    time::{Duration, Instant},
};

const FRAME_INTERVAL: Duration = Duration::from_millis(90);
pub(crate) type CursorPixel = ([i32; 2], [u8; 4], [u8; 6]);

mod layout;
pub(crate) use layout::{covered, Resize};
#[cfg(windows)]
mod mask;
mod preview;
pub(crate) mod rows;
mod toolbar;

#[cfg(windows)]
fn panel_title() -> String {
    format!("RitsukageCapture · {}", crate::Tool::LongScreenshot.title())
}

fn store_block(lines: &[&[u8]]) -> std::io::Result<memmap2::Mmap> {
    use std::io::Write;
    let mut file = tempfile::tempfile()?;
    {
        let mut out = std::io::BufWriter::with_capacity(256 * 1024, &mut file);
        for row in lines {
            out.write_all(row)?;
        }
        out.flush()?;
    }
    // The unnamed file has no other writer. Its only handle closes here and
    // the immutable mapping lives until the final strip reference is dropped.
    unsafe { memmap2::Mmap::map(&file) }
}

enum Request {
    Auto,
    Offset(isize),
}
struct Sample {
    frame: image::RgbaImage,
    movement: Request,
    #[cfg(not(target_os = "linux"))]
    hdr: Option<(ritsukage_desktop::HdrImage, bool)>,
}
#[cfg(not(target_os = "linux"))]
impl Sample {
    fn from_hdr((hdr, alpha): ritsukage_desktop::HdrSnapshot, movement: Request, tone: u8) -> Self {
        let mut frame = crate::selection::hdr_preview(&hdr, tone);
        let translucent = alpha.is_some();
        if let Some(mask) = alpha {
            for (pixel, a) in frame.pixels_mut().zip(mask) {
                pixel[3] = a;
            }
        }
        Self {
            frame,
            hdr: Some((hdr, translucent)),
            movement,
        }
    }
}

// There is one in-flight frame at most. A slow compositor or portal chooser
// never blocks the UI and never builds a queue of stale screenshots.
struct Source {
    tx: SyncSender<(Request, Vec<u8>)>,
    rx: Receiver<Result<Option<Sample>, String>>,
    pending: bool,
    recycle: Vec<u8>,
}
impl Source {
    fn open(mut target: Target, ctx: egui::Context, _hdr_tone: Option<u8>) -> Self {
        target.cursor = false;
        let (tx, requests) = mpsc::sync_channel::<(Request, Vec<u8>)>(1);
        let (results, rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || {
            // Open the stream only after the selection window has left the
            // compositor. Some backends queue their first frame at open.
            let Ok(first) = requests.recv() else { return };
            let requests = std::iter::once(first).chain(requests);
            #[cfg(not(target_os = "linux"))]
            if let Some(tone) = _hdr_tone {
                #[cfg(windows)]
                let source = match ritsukage_desktop::HdrImageSource::open(target) {
                    Ok(source) => source,
                    Err(e) => {
                        let _ = results.send(Err(e.to_string()));
                        ctx.request_repaint();
                        return;
                    }
                };
                for (movement, _) in requests {
                    #[cfg(windows)]
                    let next = source.next(Duration::from_millis(180));
                    #[cfg(target_os = "macos")]
                    let next = target.snapshot_hdr_with_alpha().map(Some);
                    let result = next
                        .map(|frame| frame.map(|hdr| Sample::from_hdr(hdr, movement, tone)))
                        .map_err(|e| e.to_string());
                    if results.send(result).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
                return;
            }
            let stream = match LiveSource::open(target, 12) {
                Ok(s) => s,
                Err(e) => {
                    let _ = results.send(Err(e.to_string()));
                    ctx.request_repaint();
                    return;
                }
            };
            for (movement, buffer) in requests {
                if !buffer.is_empty() {
                    stream.recycle(buffer);
                }
                let result = stream
                    .next(Duration::from_millis(180))
                    .map_err(|e| e.to_string())
                    .and_then(|frame| {
                        frame
                            .map(|f| {
                                let frame = image::RgbaImage::from_raw(f.width, f.height, f.raw)
                                    .ok_or_else(|| {
                                        tr!(scroll_capture_frame_read_failed).to_string()
                                    })?;
                                Ok(Sample {
                                    frame,
                                    movement,
                                    #[cfg(not(target_os = "linux"))]
                                    hdr: None,
                                })
                            })
                            .transpose()
                    });
                if results.send(result).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
        Self {
            tx,
            rx,
            pending: false,
            recycle: Vec::new(),
        }
    }
    fn request(&mut self, movement: Request) {
        if !self.pending {
            self.pending = self
                .tx
                .try_send((movement, std::mem::take(&mut self.recycle)))
                .is_ok();
        }
    }
    fn poll(&mut self) -> Result<Option<Sample>, String> {
        match self.rx.try_recv() {
            Ok(result) => {
                self.pending = false;
                result
            }
            Err(mpsc::TryRecvError::Empty) => Ok(None),
            Err(mpsc::TryRecvError::Disconnected) => Err(tr!(scroll_capture_ended).into()),
        }
    }
}

struct Wheel {
    rect: [i32; 4],
    outside: bool,
    #[cfg(windows)]
    control: Option<isize>,
}
impl Wheel {
    fn new(rect: [i32; 4]) -> Self {
        let [left, top, width, height] = rect;
        let (x, y) = (left + width / 2, top + height / 2);
        Self {
            rect,
            outside: !Self::center(x, y),
            #[cfg(windows)]
            control: ritsukage_desktop::control_at_point(x, y).ok().flatten(),
        }
    }
    #[cfg(windows)]
    fn center(x: i32, y: i32) -> bool {
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::SetPhysicalCursorPos(x, y) != 0 }
    }
    #[cfg(target_os = "macos")]
    fn center(x: i32, y: i32) -> bool {
        #[repr(C)]
        struct Point {
            x: f64,
            y: f64,
        }
        #[link(name = "ApplicationServices", kind = "framework")]
        extern "C" {
            fn CGWarpMouseCursorPosition(point: Point) -> i32;
        }
        unsafe {
            CGWarpMouseCursorPosition(Point {
                x: x as f64,
                y: y as f64,
            }) == 0
        }
    }
    #[cfg(target_os = "linux")]
    fn center(x: i32, y: i32) -> bool {
        use std::ffi::{c_char, c_void};
        #[link(name = "X11")]
        extern "C" {
            fn XOpenDisplay(display: *const c_char) -> *mut c_void;
            fn XDefaultRootWindow(display: *mut c_void) -> std::ffi::c_ulong;
            fn XWarpPointer(
                display: *mut c_void,
                source: std::ffi::c_ulong,
                dest: std::ffi::c_ulong,
                left: i32,
                top: i32,
                width: u32,
                height: u32,
                x: i32,
                y: i32,
            ) -> i32;
            fn XCloseDisplay(display: *mut c_void) -> i32;
        }
        unsafe {
            let display = XOpenDisplay(std::ptr::null());
            if display.is_null() {
                return false;
            }
            let moved = XWarpPointer(display, 0, XDefaultRootWindow(display), 0, 0, 0, 0, x, y);
            XCloseDisplay(display);
            moved != 0
        }
    }
    #[cfg(windows)]
    fn send(&mut self, axis: ScrollAxis, x: i32, y: i32) -> AutomaticScrollInputResult {
        use windows_sys::Win32::UI::WindowsAndMessaging::{
            GetScrollInfo, GetWindowThreadProcessId, SendMessageTimeoutW, SB_HORZ, SB_VERT,
            SCROLLINFO, SIF_PAGE, SIF_POS, SIF_RANGE, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_MOUSEHWHEEL,
            WM_MOUSEWHEEL,
        };
        let Ok(Some(hwnd)) = ritsukage_desktop::control_at_point(x, y) else {
            return AutomaticScrollInputResult::Unavailable;
        };
        if self.control.is_some_and(|previous| previous != hwnd) {
            return AutomaticScrollInputResult::Unavailable;
        }
        let mut pid = 0;
        unsafe {
            GetWindowThreadProcessId(hwnd as _, &mut pid);
        }
        if pid == 0 || pid == std::process::id() {
            return AutomaticScrollInputResult::Unavailable;
        }
        self.control = Some(hwnd);
        let bar = if axis == ScrollAxis::Vertical {
            SB_VERT
        } else {
            SB_HORZ
        };
        let mut info = SCROLLINFO {
            cbSize: std::mem::size_of::<SCROLLINFO>() as u32,
            fMask: SIF_RANGE | SIF_POS | SIF_PAGE,
            ..Default::default()
        };
        if unsafe { GetScrollInfo(hwnd as _, bar, &mut info) } != 0
            && info.nMax > info.nMin
            && info.nPage > 0
            && i64::from(info.nPos) + i64::from(info.nPage) > i64::from(info.nMax)
        {
            return AutomaticScrollInputResult::AtEnd;
        }
        let (Ok(x), Ok(y)) = (i16::try_from(x), i16::try_from(y)) else {
            return AutomaticScrollInputResult::Unavailable;
        };
        let coordinates = ((y as u16 as u32) << 16) | x as u16 as u32;
        let (message, delta) = match axis {
            ScrollAxis::Vertical => (WM_MOUSEWHEEL, -120i16),
            ScrollAxis::Horizontal => (WM_MOUSEHWHEEL, 120i16),
        };
        let ok = unsafe {
            SendMessageTimeoutW(
                hwnd as _,
                message,
                (delta as u16 as usize) << 16,
                coordinates as isize,
                SMTO_ABORTIFHUNG | SMTO_BLOCK,
                100,
                std::ptr::null_mut(),
            )
        };
        if ok != 0 {
            AutomaticScrollInputResult::Sent
        } else {
            AutomaticScrollInputResult::Failed
        }
    }
    #[cfg(target_os = "macos")]
    fn send(&mut self, axis: ScrollAxis, _x: i32, _y: i32) -> AutomaticScrollInputResult {
        use std::ffi::c_void;
        #[link(name = "ApplicationServices", kind = "framework")]
        extern "C" {
            fn CGPreflightPostEventAccess() -> bool;
            fn CGEventCreateScrollWheelEvent(
                source: *const c_void,
                units: u32,
                wheels: u32,
                first: i32,
                ...
            ) -> *const c_void;
            fn CGEventPost(tap: u32, event: *const c_void);
            fn CFRelease(obj: *const c_void);
        }
        unsafe {
            if !CGPreflightPostEventAccess() {
                return AutomaticScrollInputResult::Unavailable;
            }
            let (vertical, horizontal) = match axis {
                ScrollAxis::Vertical => (-1, 0),
                ScrollAxis::Horizontal => (0, -1),
            };
            let event = CGEventCreateScrollWheelEvent(std::ptr::null(), 1, 2, vertical, horizontal);
            if event.is_null() {
                return AutomaticScrollInputResult::Failed;
            }
            CGEventPost(0, event);
            CFRelease(event);
        }
        AutomaticScrollInputResult::Sent
    }
    #[cfg(target_os = "linux")]
    fn send(&mut self, axis: ScrollAxis, _x: i32, _y: i32) -> AutomaticScrollInputResult {
        use std::ffi::{c_char, c_void};
        if ritsukage_desktop::portal_session() {
            return AutomaticScrollInputResult::Unavailable;
        }
        #[link(name = "X11")]
        extern "C" {
            fn XOpenDisplay(display: *const c_char) -> *mut c_void;
            fn XCloseDisplay(display: *mut c_void) -> i32;
        }
        // XTest is optional on minimal distributions. Load only for auto-scroll.
        #[link(name = "dl")]
        extern "C" {
            fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
            fn dlsym(handle: *mut c_void, name: *const c_char) -> *mut c_void;
            fn dlclose(handle: *mut c_void) -> i32;
        }
        type Button = unsafe extern "C" fn(*mut c_void, u32, i32, usize) -> i32;
        unsafe {
            let library = dlopen(c"libXtst.so.6".as_ptr(), 1);
            if library.is_null() {
                return AutomaticScrollInputResult::Unavailable;
            }
            let symbol = dlsym(library, c"XTestFakeButtonEvent".as_ptr());
            let display = XOpenDisplay(std::ptr::null());
            let mut result = AutomaticScrollInputResult::Unavailable;
            if !display.is_null() {
                if !symbol.is_null() {
                    let button: Button = std::mem::transmute(symbol);
                    let code = if axis == ScrollAxis::Vertical { 5 } else { 7 };
                    let pressed = button(display, code, 1, 0);
                    let released = button(display, code, 0, 0);
                    result = if pressed != 0 && released != 0 {
                        AutomaticScrollInputResult::Sent
                    } else {
                        AutomaticScrollInputResult::Failed
                    };
                }
                XCloseDisplay(display);
            }
            dlclose(library);
            result
        }
    }
}
impl AutomaticScrollInput for Wheel {
    fn scroll(&mut self, axis: ScrollAxis, _offset: usize) -> AutomaticScrollInputResult {
        let [left, top, width, height] = self.rect;
        let Ok((x, y)) = ritsukage_desktop::cursor_position() else {
            return AutomaticScrollInputResult::Unavailable;
        };
        self.outside = x < left || y < top || x >= left + width || y >= top + height;
        if self.outside {
            return AutomaticScrollInputResult::PointerOutside;
        }
        self.send(axis, left + width / 2, top + height / 2)
    }
}

pub(crate) enum ScrollAction {
    Edit(image::RgbaImage),
    Pin(image::RgbaImage),
    #[cfg(not(target_os = "linux"))]
    PinHdr(crate::selection::HdrPin),
    Copied,
    Cancel,
}

enum Finished {
    Save(tempfile::NamedTempFile, PathBuf, bool),
    #[cfg(not(target_os = "linux"))]
    Hdr(Box<scroll_hdr::Staged>),
    Text(Vec<(String, egui::Rect)>),
    RecognitionBackup(tempfile::NamedTempFile),
}
struct OutputJob {
    rx: Receiver<(ScrollCapture, Result<Finished, String>)>,
    cancelled: Arc<AtomicBool>,
    quick: bool,
}
impl Drop for OutputJob {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

pub(crate) struct ScrollTool {
    output: Option<OutputJob>,
    recognition: Option<crate::selection::ScrollRecognition>,
    save_dialog: Option<crate::selection::SaveDialog>,
    capture: Option<ScrollCapture>,
    cursor: Vec<CursorPixel>,
    #[cfg(not(target_os = "linux"))]
    hdr: Option<scroll_hdr::Color>,
    source: Option<Source>,
    target: Target,
    options: ScrollOptions,
    automatic: Option<AutomaticScrollController<Wheel>>,
    running: bool,
    step: isize,
    message: String,
    preview: preview::Preview,
    controls: toolbar::Controls,
    layout: layout::Layout,
    matched: bool,
    failed: bool,
    unmatched_since: Option<Instant>,
    action: Option<ScrollAction>,
    started: Instant,
    next: Instant,
    dims: (u32, u32),
    resume: bool,
    resume_auto: bool,
    excluded: bool,
    bounds: Option<[i32; 4]>,
    obstructed: bool,
    minimizing: Option<Instant>,
}
impl Default for ScrollTool {
    fn default() -> Self {
        Self {
            capture: None,
            cursor: Vec::new(),
            #[cfg(not(target_os = "linux"))]
            hdr: None,
            output: None,
            recognition: None,
            save_dialog: None,
            source: None,
            target: Target::default(),
            options: ScrollOptions {
                maximum_length: 2_000_000,
                maximum_bytes: 8 * 1024 * 1024 * 1024,
                minimum_overlap_percent: 30,
                ..ScrollOptions::default()
            },
            automatic: None,
            running: false,
            step: 120,
            message: String::new(),
            preview: preview::Preview::default(),
            controls: toolbar::Controls::default(),
            layout: layout::Layout::default(),
            matched: false,
            failed: false,
            unmatched_since: None,
            action: None,
            started: Instant::now(),
            next: Instant::now(),
            dims: (0, 0),
            resume: false,
            resume_auto: false,
            excluded: false,
            bounds: None,
            obstructed: false,
            minimizing: None,
        }
    }
}

impl ScrollTool {
    pub(crate) fn paired_output(&self) -> bool {
        #[cfg(not(target_os = "linux"))]
        return self.hdr.is_some_and(|color| color.both);
        #[cfg(target_os = "linux")]
        false
    }

    pub(crate) fn active(&self) -> bool {
        self.running || self.source.is_some()
    }
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
    pub(crate) fn prepare(&mut self, target: Target) {
        self.reset();
        self.target = target;
        self.bounds = target.bounds().ok();
    }
    pub(crate) fn region(&self) -> Option<[i32; 4]> {
        self.bounds
    }
    pub(crate) fn take_action(&mut self) -> Option<ScrollAction> {
        self.action.take()
    }

    fn open_source(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_os = "linux"))]
        let tone = self.hdr.map(|hdr| hdr.tone);
        #[cfg(target_os = "linux")]
        let tone = None;
        self.source = Some(Source::open(self.target, ctx.clone(), tone));
    }

    fn start(&mut self, ctx: &egui::Context, target: Target, once: Option<Request>) {
        self.failed = false;
        self.controls.pending = false;
        if self.obstructed {
            if once.is_some() {
                self.message = tr!(scroll_capture_move_panel_hint).into();
                return;
            }
            self.minimizing = Some(Instant::now());
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        if self.capture.is_none() {
            self.target = target;
        }
        if self.minimizing.is_none() {
            self.open_source(ctx);
        }
        self.next = Instant::now() + Duration::from_millis(150);
        self.started = Instant::now();
        self.running = once.is_none();
        if let (Some(request), Some(source)) = (once, self.source.as_mut()) {
            source.request(request);
        }
        self.message = tr!(scroll_capture_waiting_for_frame).into();
        ctx.request_repaint();
    }

    fn pause(&mut self) {
        self.minimizing = None;
        self.controls.waiting_for_pointer = false;
        self.running = false;
        self.source = None;
        self.automatic = None;
    }

    fn receive(&mut self, sample: Sample) -> Result<(), String> {
        let dims = sample.frame.dimensions();
        #[cfg(not(target_os = "linux"))]
        let hdr = if let Some(color) = self.hdr.as_mut() {
            let (hdr, translucent) = sample.hdr.as_ref().ok_or(tr!(scroll_no_hdr_frame))?;
            color.update(hdr, *translucent, self.capture.is_none())?;
            Some(hdr.as_bytes())
        } else {
            None
        };
        #[cfg(target_os = "linux")]
        let hdr = None;
        if self.capture.is_none() {
            self.dims = dims;
            self.capture = Some(
                ScrollCapture::new(dims.0 as usize, dims.1 as usize, self.options.clone())
                    .map_err(|e| e.to_string())?,
            );
        } else if dims != self.dims {
            return Err(tr!(scroll_capture_source_resized).into());
        }
        let capture = self.capture.as_mut().unwrap();
        let before = (capture.width(), capture.height());
        let offset = match sample.movement {
            Request::Auto => None,
            Request::Offset(delta) => Some(capture.position() + delta),
        };
        let result = capture
            .append_sample(&sample.frame, hdr, offset)
            .map_err(|e| e.to_string())?;
        if result.status == ScrollStatus::Started && !self.cursor.is_empty() {
            if let Some([left, top, ..]) = self.bounds {
                capture.set_cursor(
                    self.cursor
                        .iter()
                        .map(|&([x, y], rgba, linear)| ([x - left, y - top], rgba, linear)),
                );
            }
        }
        let size = (result.width, result.height);
        if size != before {
            capture
                .cache_pixels(32 * 1024 * 1024, store_block)
                .map_err(|e| tr!(scroll_capture_cache_failed, e))?;
        }
        if !capture.has_hdr() {
            if let Some(source) = self.source.as_mut() {
                source.recycle = sample.frame.into_raw();
            }
        }
        if !self.running {
            self.source = None;
        }
        self.failed = false;
        self.matched = matches!(
            result.status,
            ScrollStatus::Started | ScrollStatus::Appended | ScrollStatus::AlreadyCovered
        );
        if result.status == ScrollStatus::Unmatched {
            self.unmatched_since.get_or_insert_with(Instant::now);
        } else if self.unmatched_since.take().is_some() {
            self.message.clear();
        }
        match result.status {
            ScrollStatus::Started => self.message = tr!(scroll_capture_first_frame_hint).into(),
            ScrollStatus::Appended => {
                self.message = tr!(
                    scroll_capture_stitch_result,
                    result.added,
                    result.confidence * 100.0
                )
            }
            ScrollStatus::AlreadyCovered if before != size => {
                self.message = tr!(scroll_capture_trimmed_to_view).into()
            }
            ScrollStatus::AlreadyCovered => {
                if !self.running {
                    self.message = tr!(scroll_capture_duplicate_view).into();
                }
            }
            ScrollStatus::Unmatched => {
                self.message = tr!(scroll_capture_manual_alignment_hint).into()
            }
            ScrollStatus::LimitReached => {
                self.pause();
                self.message = tr!(scroll_capture_limit_reached).into();
            }
        }
        if size != before {
            self.invalidate_preview();
        }
        self.observe(result.status);
        Ok(())
    }

    fn observe(&mut self, status: ScrollStatus) {
        if let (Some(auto), Some(capture)) = (self.automatic.as_mut(), self.capture.as_ref()) {
            // Translate the signed position into the controller's unsigned range.
            let position = self
                .options
                .maximum_length
                .checked_add_signed(capture.position())
                .unwrap();
            auto.observe(
                status,
                position,
                self.started.elapsed().as_millis() as u64,
                self.options.axis,
            );
            self.controls.waiting_for_pointer =
                auto.input_mut().outside && auto.state() == AutomaticScrollState::Running;
            if self.controls.waiting_for_pointer {
                self.message = tr!(scroll_capture_auto_start_hint).into();
            }
            if !auto.wants_observation() {
                self.message = match auto.state() {
                    AutomaticScrollState::NoChange | AutomaticScrollState::AtEnd => {
                        tr!(scroll_capture_end_reached)
                    }
                    AutomaticScrollState::Paused => {
                        tr!(scroll_capture_reverse_paused)
                    }
                    AutomaticScrollState::Unmatched => tr!(scroll_capture_match_lost),
                    _ => tr!(scroll_capture_auto_scroll_unavailable),
                }
                .into();
                self.pause();
            }
        }
    }

    fn poll(&mut self, ctx: &egui::Context) -> Result<(), String> {
        if self.active() {
            ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            if self.minimizing.is_some() {
                ctx.request_repaint_after(Duration::from_millis(50));
                return Ok(());
            }
        }
        if let Some(source) = self.source.as_mut() {
            if let Some(sample) = source.poll()? {
                self.receive(sample)?;
            } else if !source.pending {
                if !self.running {
                    self.pause();
                    self.message = tr!(scroll_capture_no_new_frame).into();
                } else if Instant::now() >= self.next {
                    // Event-driven desktop APIs may return no frame if nothing moved.
                    self.observe(ScrollStatus::AlreadyCovered);
                }
            }
        }
        if let Some(source) = self.source.as_mut() {
            if self.running && !source.pending && Instant::now() >= self.next {
                source.request(Request::Auto);
                self.next = Instant::now() + FRAME_INTERVAL;
            }
            ctx.request_repaint_after(Duration::from_millis(40));
        }
        Ok(())
    }
    fn pixels(&self) -> Result<image::RgbaImage, String> {
        export_image(self.capture.as_ref().ok_or(tr!(scroll_preview_no_frame))?)
    }
    fn process_output(
        &mut self,
        ctx: &egui::Context,
        quick: bool,
        job: impl FnOnce(&ScrollCapture, &AtomicBool) -> Result<Finished, String> + Send + 'static,
    ) {
        let Some(capture) = self.capture.take() else {
            return;
        };
        let (tx, rx) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        let cancelled = Arc::new(AtomicBool::new(false));
        self.output = Some(OutputJob {
            rx,
            quick,
            cancelled: cancelled.clone(),
        });
        std::thread::spawn(move || {
            let result = job(&capture, &cancelled);
            let _ = tx.send((capture, result));
            ctx.request_repaint();
        });
    }

    fn file_action(
        &mut self,
        action: Output,
        settings: &Settings,
        ctx: &egui::Context,
    ) -> Result<Option<PathBuf>, String> {
        use crate::selection::{
            scroll_autosave, scroll_copy, scroll_quick_path, scroll_quick_save,
        };
        use ritsukage_settings_core::storage::{AfterSave, Format, SizeMode};
        let directory = &settings.output_directory;
        self.resume = self.running;
        self.resume_auto = self.automatic.is_some();
        self.pause();
        let scale = self.layout.source_scale;
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("scroll-capture-scale"), scale));
        let profile = &settings.storage.quick;
        let dpi = settings.storage.dpi;
        let original_png = profile.format == Format::Png
            && settings.storage.after_save != AfterSave::CopyImage
            && profile.output_size.mode == SizeMode::Original
            && dpi.scale_for(dpi.long_screenshot_save, scale) == 1.;
        let file_only = self.capture.as_ref().is_some_and(file_only);
        #[cfg(not(target_os = "linux"))]
        if let Some(hdr) = self.hdr {
            let capture = self.capture.as_ref().unwrap();
            match action {
                Output::Copy | Output::Pin => {
                    let pin = matches!(action, Output::Pin);
                    let output = hdr.pin_or_copy(
                        ctx,
                        directory,
                        capture,
                        !pin || settings.capture.pin_and_copy,
                    )?;
                    self.action = Some(if pin {
                        ScrollAction::PinHdr(output)
                    } else {
                        ScrollAction::Copied
                    });
                    return Ok(None);
                }
                Output::Edit => {
                    hdr.backup_on_edit(ctx, directory, capture)?;
                    self.action = Some(ScrollAction::Edit(self.pixels()?));
                    return Ok(None);
                }
                Output::Save => return self.hdr_save(ctx, directory, hdr, None),
                Output::SaveAs => {
                    self.save_dialog = Some(hdr.dialog(ctx, directory, capture, file_only)?);
                    ctx.request_repaint();
                    return Ok(None);
                }
                Output::Ocr => {}
            }
        }
        match action {
            Output::Edit | Output::Pin | Output::Copy => {
                let image = self.pixels()?;
                if matches!(action, Output::Copy)
                    || (matches!(action, Output::Pin) && settings.capture.pin_and_copy)
                {
                    scroll_copy(ctx, &image)?;
                }
                report_autosave(ctx, scroll_autosave(ctx, directory, &image));
                self.action = Some(match action {
                    Output::Pin => ScrollAction::Pin(image),
                    Output::Edit => ScrollAction::Edit(image),
                    _ => ScrollAction::Copied,
                });
            }
            Output::Ocr => {
                self.message = tr!(scroll_capture_recognizing_text).into();
                let language = settings.translation.recognition.language_tag.clone();
                self.process_output(ctx, false, move |capture, cancelled| {
                    recognize(
                        capture,
                        cancelled,
                        (!language.is_empty()).then_some(language.as_str()),
                    )
                });
            }
            Output::Save if !file_only && !original_png => {
                let image = self.pixels()?;
                let path = scroll_quick_save(ctx, directory, &image)?;
                report_autosave(ctx, scroll_autosave(ctx, directory, &image));
                return Ok(Some(path));
            }
            Output::SaveAs => {
                let capture = self.capture.as_ref().unwrap();
                let size = (capture.width() as u32, capture.height() as u32);
                self.save_dialog = Some(crate::selection::SaveDialog::scroll(
                    ctx, directory, size, file_only,
                )?);
                ctx.request_repaint();
            }
            Output::Save => {
                let image = self.capture.as_ref().unwrap();
                let size = rows::output_size(
                    (image.width() as u32, image.height() as u32),
                    profile,
                    dpi.scale_for(dpi.long_screenshot_save, scale),
                )?;
                let (path, overwrite) = scroll_quick_path(ctx, directory, size.0, size.1)?;
                self.message = tr!(scroll_capture_saving).into();
                self.process_output(ctx, true, move |capture, cancelled| {
                    prepare_save(capture, size, path, overwrite, cancelled)
                });
            }
        }
        Ok(None)
    }

    #[cfg(not(target_os = "linux"))]
    fn hdr_save(
        &mut self,
        ctx: &egui::Context,
        directory: &Path,
        hdr: scroll_hdr::Color,
        selected: Option<(&Path, bool)>,
    ) -> Result<Option<PathBuf>, String> {
        let capture = self.capture.as_ref().unwrap();
        match hdr.save(ctx, directory, capture, selected, file_only(capture))? {
            scroll_hdr::Save::Complete(path) => Ok(Some(path)),
            scroll_hdr::Save::Stream(plan) => {
                self.message = tr!(scroll_capture_saving).into();
                self.process_output(ctx, selected.is_none(), move |capture, cancelled| {
                    plan.stage(capture, cancelled)
                        .map(|files| Finished::Hdr(Box::new(files)))
                });
                Ok(None)
            }
        }
    }

    fn poll_save_dialog(
        &mut self,
        ctx: &egui::Context,
        settings: &Settings,
    ) -> Result<Option<PathBuf>, String> {
        use crate::selection::{scroll_autosave, scroll_save_as, SaveChoice};
        let Some(mut dialog) = self.save_dialog.take() else {
            return Ok(None);
        };
        match dialog.poll(ctx)? {
            SaveChoice::Pending => self.save_dialog = Some(dialog),
            SaveChoice::Cancel => self.resume_capture(ctx),
            SaveChoice::Save(path, overwrite) => {
                #[cfg(not(target_os = "linux"))]
                if let Some(hdr) = self.hdr {
                    return self.hdr_save(
                        ctx,
                        &settings.output_directory,
                        hdr,
                        Some((&path, overwrite)),
                    );
                }
                if let Some(image) = self.capture.as_ref().filter(|capture| file_only(capture)) {
                    let dpi = settings.storage.dpi;
                    let size = rows::output_size(
                        (image.width() as u32, image.height() as u32),
                        &settings.storage.manual,
                        dpi.scale_for(dpi.long_screenshot_save, self.layout.source_scale),
                    )?;
                    self.message = tr!(scroll_capture_saving).into();
                    self.process_output(ctx, false, move |capture, cancelled| {
                        prepare_save(capture, size, path, overwrite, cancelled)
                    });
                } else {
                    let image = self.pixels()?;
                    scroll_save_as(ctx, &settings.output_directory, &image, &path, overwrite)?;
                    report_autosave(
                        ctx,
                        scroll_autosave(ctx, &settings.output_directory, &image),
                    );
                    return Ok(Some(path));
                }
            }
        }
        Ok(None)
    }

    fn resume_capture(&mut self, ctx: &egui::Context) {
        if std::mem::take(&mut self.resume) {
            self.start(ctx, self.target, None);
            if std::mem::take(&mut self.resume_auto) {
                self.toggle_auto(ctx);
            }
        }
    }

    fn copy_recognition(&mut self, ctx: &egui::Context, settings: &Settings, text: String) {
        use ritsukage_settings_core::storage::triggers::SCROLLING;
        ctx.copy_text(text);
        if settings.storage.auto_enabled && settings.storage.triggers & SCROLLING != 0 {
            if self.capture.as_ref().is_some_and(file_only) {
                self.message = tr!(scroll_capture_saving).into();
                self.process_output(ctx, false, |capture, cancelled| {
                    let mut file = tempfile::Builder::new()
                        .suffix(".png")
                        .tempfile()
                        .map_err(|e| e.to_string())?;
                    rows::write_sdr(
                        (capture.width() as u32, capture.height() as u32),
                        capture,
                        file.as_file_mut(),
                        cancelled,
                    )
                    .map_err(|e| e.to_string())?;
                    Ok(Finished::RecognitionBackup(file))
                });
                return;
            }
            report_autosave(
                ctx,
                self.pixels().and_then(|image| {
                    crate::selection::scroll_autosave(ctx, &settings.output_directory, &image)
                }),
            );
        }
        self.action = Some(ScrollAction::Copied);
    }

    fn recognition_panel(&mut self, ui: &mut egui::Ui, settings: &mut Settings) {
        let _ = self.toolbar(ui, settings);
        let mut copy = None;
        let mut close = false;
        let builder = egui::ViewportBuilder::default()
            .with_title(tr!(capture_text_recognition_title))
            .with_always_on_top()
            .with_inner_size([820., 560.])
            .with_min_inner_size([480., 320.]);
        crate::show_viewport(
            ui.ctx(),
            egui::ViewportId::from_hash_of("scroll-text"),
            builder,
            |panel, _| {
                close = panel
                    .input(|i| i.viewport().close_requested() || i.key_pressed(egui::Key::Escape));
                egui::Frame::central_panel(panel.style())
                    .inner_margin(10)
                    .show(panel, |panel| {
                        copy = self
                            .recognition
                            .as_mut()
                            .unwrap()
                            .ui(panel, &mut settings.translation.recognition);
                    });
            },
        );
        if let Some(text) = copy {
            self.recognition = None;
            self.copy_recognition(ui.ctx(), settings, text);
        } else if close {
            self.recognition = None;
            self.resume_capture(ui.ctx());
            ui.ctx().request_repaint();
        }
    }

    pub(crate) fn ui(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
    ) -> Result<Option<PathBuf>, String> {
        let manual =
            self.save_dialog.is_some() || self.output.as_ref().is_some_and(|job| !job.quick);
        let saved = self.panel(ui, settings)?;
        let timing = match self.action {
            Some(ScrollAction::Copied) => 16,
            Some(ScrollAction::Pin(_)) => 2,
            #[cfg(not(target_os = "linux"))]
            Some(ScrollAction::PinHdr(_)) => 2,
            _ if saved.is_some() => {
                if manual {
                    4
                } else {
                    8
                }
            }
            _ => return Ok(saved),
        };
        crate::selection::capture_sound(&settings.capture, timing);
        Ok(saved)
    }

    fn panel(
        &mut self,
        ui: &mut egui::Ui,
        settings: &mut Settings,
    ) -> Result<Option<PathBuf>, String> {
        if ui.input(|i| i.viewport().close_requested()) {
            self.reset();
            return Ok(None);
        }
        if self.save_dialog.is_some() {
            match self.poll_save_dialog(ui.ctx(), settings) {
                Ok(path) => return Ok(path),
                Err(error) => {
                    self.failed = true;
                    self.message = error;
                    ui.ctx().request_repaint();
                }
            }
        }
        if self.recognition.is_some() {
            self.recognition_panel(ui, settings);
            return Ok(None);
        }
        if settings.capture.scroll_respond_shortcuts
            && ui.input(|i| {
                i.key_pressed(egui::Key::Escape)
                    || (i.key_pressed(egui::Key::W) && i.modifiers.command)
            })
        {
            if self.controls.details() && self.output.is_none() {
                self.dismiss_dialog();
                ui.ctx().request_repaint();
                return Ok(None);
            }
            self.reset();
            self.action = Some(ScrollAction::Cancel);
            return Ok(None);
        }
        if let Some(job) = self.output.as_ref() {
            match job.rx.try_recv() {
                Ok((capture, result)) => {
                    self.capture = Some(capture);
                    let quick = job.quick;
                    self.output = None;
                    match result {
                        #[cfg(not(target_os = "linux"))]
                        Ok(Finished::Hdr(files)) => {
                            match files.publish(
                                ui.ctx(),
                                &settings.output_directory,
                                self.capture.as_ref().unwrap(),
                                quick,
                            ) {
                                Ok(path) => return Ok(Some(path)),
                                Err(error) => {
                                    self.failed = true;
                                    self.message = error;
                                }
                            }
                        }
                        Ok(Finished::Save(file, path, overwrite)) => {
                            match publish(file, &path, overwrite) {
                                Ok(()) => {
                                    crate::selection::scroll_saved_path(
                                        ui.ctx(),
                                        &settings.output_directory,
                                        &path,
                                        quick,
                                    );
                                    report_autosave(
                                        ui.ctx(),
                                        crate::selection::scroll_autosave_path(
                                            ui.ctx(),
                                            &settings.output_directory,
                                            &path,
                                        ),
                                    );
                                    return Ok(Some(path));
                                }
                                Err(error) => {
                                    self.failed = true;
                                    self.message = error;
                                }
                            }
                        }
                        Ok(Finished::RecognitionBackup(file)) => {
                            report_autosave(
                                ui.ctx(),
                                crate::selection::scroll_autosave_path(
                                    ui.ctx(),
                                    &settings.output_directory,
                                    file.path(),
                                ),
                            );
                            self.action = Some(ScrollAction::Copied);
                            return Ok(None);
                        }
                        Ok(Finished::Text(mut rows)) => {
                            let prefs = &settings.translation.recognition;
                            if prefs.show_dialog_on_recognition {
                                let image = self.capture.as_ref().unwrap();
                                let thumb = image.preview(2048, 2048).map_err(|e| e.to_string())?;
                                let scale = egui::vec2(
                                    thumb.width as f32 / image.width() as f32,
                                    thumb.height as f32 / image.height() as f32,
                                );
                                for (_, rect) in &mut rows {
                                    *rect = egui::Rect::from_min_max(
                                        (rect.min.to_vec2() * scale).to_pos2(),
                                        (rect.max.to_vec2() * scale).to_pos2(),
                                    );
                                }
                                let image = image::RgbaImage::from_raw(
                                    thumb.width as u32,
                                    thumb.height as u32,
                                    thumb.pixels,
                                )
                                .unwrap();
                                self.message.clear();
                                self.dismiss_dialog();
                                self.recognition = Some(crate::selection::ScrollRecognition::new(
                                    ui.ctx(),
                                    rows,
                                    Arc::new(image),
                                    prefs,
                                ));
                                self.recognition_panel(ui, settings);
                            } else {
                                let text = rows
                                    .into_iter()
                                    .map(|(line, _)| line)
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                self.copy_recognition(ui.ctx(), settings, prefs.format(&text));
                            }
                            return Ok(None);
                        }
                        Err(error) => {
                            self.failed = true;
                            self.message = error;
                        }
                    }
                }
                Err(mpsc::TryRecvError::Empty) => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(&self.message);
                        if ui.button(tr!(cancel_and_close)).clicked() {
                            self.reset();
                            self.action = Some(ScrollAction::Cancel);
                        }
                    });
                    ui.ctx().request_repaint_after(Duration::from_millis(100));
                    return Ok(None);
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.output = None;
                    self.failed = true;
                    self.message = tr!(scroll_capture_processing_interrupted).into();
                }
            }
        }
        let ctx = ui.ctx().clone();
        self.place(&ctx);
        self.initialize(&ctx, settings);
        if !self.controls.confirming() && self.layout.dragging.is_none() {
            if let Err(error) = self.poll(&ctx) {
                self.pause();
                self.failed = true;
                self.message = error;
                ctx.request_repaint();
            }
        }
        self.show_borders(&ctx);
        self.show_preview(&ctx);
        if let Some(output) = self.toolbar(ui, settings) {
            match self.file_action(output, settings, &ctx) {
                Ok(path) => return Ok(path),
                Err(error) => {
                    self.failed = true;
                    self.message = error;
                    ctx.request_repaint();
                }
            }
        }
        Ok(None)
    }
}

#[derive(Clone, Copy)]
enum Output {
    Copy,
    Save,
    SaveAs,
    Edit,
    Pin,
    Ocr,
}

impl Output {
    fn needs_full_image(self) -> bool {
        matches!(self, Self::Edit | Self::Pin | Self::Copy)
    }
}
const MAX_INLINE_PIXELS: usize = 32 * 1024 * 1024;
const MAX_INLINE_LENGTH: usize = 29_000;
fn file_only(capture: &ScrollCapture) -> bool {
    capture.width().max(capture.height()) > MAX_INLINE_LENGTH
        || capture.width() * capture.height()
            > MAX_INLINE_PIXELS / if capture.has_hdr() { 2 } else { 1 }
}

fn export_image(capture: &ScrollCapture) -> Result<image::RgbaImage, String> {
    if file_only(capture) {
        return Err(tr!(scroll_capture_png_required).into());
    }
    let full = capture.export().map_err(|e| e.to_string())?;
    image::RgbaImage::from_raw(full.width as u32, full.height as u32, full.pixels)
        .ok_or_else(|| tr!(scroll_capture_invalid_image).into())
}

fn prepare_save(
    capture: &ScrollCapture,
    size: (u32, u32),
    path: PathBuf,
    overwrite: bool,
    cancelled: &AtomicBool,
) -> Result<Finished, String> {
    let parent = path
        .parent()
        .ok_or(tr!(scroll_capture_output_folder_unknown))?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let mut file = tempfile::NamedTempFile::new_in(parent).map_err(|e| e.to_string())?;
    rows::write_sdr(size, capture, file.as_file_mut(), cancelled).map_err(|e| e.to_string())?;
    // Only the live UI session may publish the file. Dropping its receiver
    // during close or cancellation discards the temporary output.
    Ok(Finished::Save(file, path, overwrite))
}

fn publish(file: tempfile::NamedTempFile, path: &Path, overwrite: bool) -> Result<(), String> {
    if overwrite {
        file.persist(path)
    } else {
        file.persist_noclobber(path)
    }
    .map_err(|e| e.to_string())?;
    Ok(())
}

// A failed secondary save must not repeat the successful primary action.
fn report_autosave(ctx: &egui::Context, result: Result<(), String>) {
    if let Err(error) = result {
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("screenshot-save-error"), error));
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }
}

fn recognize(
    capture: &ScrollCapture,
    cancelled: &AtomicBool,
    language: Option<&str>,
) -> Result<Finished, String> {
    // A halo keeps words crossing a tile boundary intact. Their centre assigns
    // each recognized word to exactly one tile.
    const STEP: usize = 1856;
    const HALO: usize = 96;
    let mut rows = Vec::new();
    for top in (0..capture.height()).step_by(STEP) {
        let mut items = Vec::new();
        let y = top.saturating_sub(HALO);
        let bottom = (top + STEP + HALO).min(capture.height());
        for left in (0..capture.width()).step_by(STEP) {
            if cancelled.load(Ordering::Relaxed) {
                return Err(tr!(capture_recognition_canceled).into());
            }
            let x = left.saturating_sub(HALO);
            let right = (left + STEP + HALO).min(capture.width());
            let tile = capture
                .tile(x, y, right - x, bottom - y)
                .map_err(|e| e.to_string())?;
            let image =
                image::RgbaImage::from_raw(tile.width as u32, tile.height as u32, tile.pixels)
                    .ok_or(tr!(capture_text_region_read_failed))?;
            for mut item in
                recognize_image_with_language(&image, false, language).map_err(|e| e.to_string())?
            {
                item.bounds[0] += x as f32;
                item.bounds[1] += y as f32;
                let [x, y, w, h] = item.bounds;
                if (left..left + STEP).contains(&((x + w / 2.) as usize))
                    && (top..top + STEP).contains(&((y + h / 2.) as usize))
                {
                    items.push(item);
                }
            }
        }
        if capture.width() > STEP {
            items.sort_by_key(|item| {
                (
                    (item.bounds[1] + item.bounds[3] * 0.5) as i32 / 8,
                    item.bounds[0] as i32,
                )
            });
        }
        rows.extend(crate::selection::lines(items));
    }
    if rows.iter().all(|(line, _)| line.trim().is_empty()) {
        return Err(tr!(capture_no_text_found).into());
    }
    Ok(Finished::Text(rows))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn png_rows_round_trip_and_quick_save_never_overwrites() {
        let mut capture = ScrollCapture::new(
            18,
            16,
            ScrollOptions {
                axis: ScrollAxis::Horizontal,
                ..Default::default()
            },
        )
        .unwrap();
        let first = (0..18 * 16 * 4).map(|i| i as u8).collect::<Vec<_>>();
        capture.append_auto(&first).unwrap();
        capture.cache_pixels(1, store_block).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("longshot.png");
        let save = |capture: &ScrollCapture, path: PathBuf, overwrite: bool| {
            let Finished::Save(file, path, overwrite) =
                prepare_save(capture, (18, 16), path, overwrite, &AtomicBool::new(false))?
            else {
                unreachable!()
            };
            publish(file, &path, overwrite)
        };
        assert!(prepare_save(
            &capture,
            (18, 16),
            path.clone(),
            false,
            &AtomicBool::new(true)
        )
        .is_err());
        assert!(!path.exists());
        drop(
            prepare_save(
                &capture,
                (18, 16),
                path.clone(),
                false,
                &AtomicBool::new(false),
            )
            .unwrap(),
        );
        assert!(!path.exists());
        save(&capture, path.clone(), false).unwrap();
        assert!(save(&capture, path.clone(), false).is_err());
        let image = image::open(&path).unwrap().into_rgba8();
        assert_eq!(image.dimensions(), (18, 16));
        assert_eq!(image.into_raw(), first);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
