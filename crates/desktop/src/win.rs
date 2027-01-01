use super::*;
use ritsukage_locale::tr;
use std::{
    mem::size_of,
    sync::{Arc, Condvar, Mutex},
    time::Instant,
};
use windows::{
    core::{factory, IInspectable, Interface},
    Foundation::TypedEventHandler,
    Graphics::{
        Capture::{
            Direct3D11CaptureFrame, Direct3D11CaptureFramePool, GraphicsCaptureItem,
            GraphicsCaptureSession,
        },
        DirectX::{Direct3D11::IDirect3DDevice, DirectXPixelFormat},
    },
    Win32::{
        Foundation::{HMODULE, HWND, RECT},
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_UNKNOWN},
            Direct3D11::*,
            Dxgi::{
                Common::{DXGI_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC},
                IDXGIAdapter, IDXGIAdapter1, IDXGIDevice,
            },
            Gdi::*,
        },
        System::WinRT::{
            Direct3D11::{CreateDirect3D11DeviceFromDXGIDevice, IDirect3DDxgiInterfaceAccess},
            Graphics::Capture::IGraphicsCaptureItemInterop,
        },
        UI::{
            HiDpi::{
                SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
                DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            },
            WindowsAndMessaging::*,
        },
    },
};

#[path = "windows_hdr.rs"]
mod hdr;
pub(super) use hdr::{hdr_unavailable, supports_hdr};
pub use hdr::{HdrFrame, HdrLiveSource, HdrRenderer};
#[path = "windows_hdr_snapshot.rs"]
mod hdr_snapshot;
pub(super) use hdr_snapshot::snapshot_hdr;
pub use hdr_snapshot::HdrImageSource;

/// Check active output color spaces without opening a duplication session.
pub(super) fn hdr_supported() -> bool {
    matches!(hdr_output(None), Ok(Some(_)))
}

fn hdr_output(
    monitor: Option<HMONITOR>,
) -> Result<Option<(IDXGIAdapter1, [u16; 32])>, CaptureError> {
    use windows::Win32::Graphics::Dxgi::{
        Common::{
            DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709, DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020,
        },
        CreateDXGIFactory1, IDXGIFactory1, IDXGIOutput6,
    };
    unsafe {
        let factory = CreateDXGIFactory1::<IDXGIFactory1>().map_err(error)?;
        for adapter_index in 0.. {
            let Ok(adapter) = factory.EnumAdapters1(adapter_index) else {
                break;
            };
            for output_index in 0.. {
                let Ok(output) = adapter.EnumOutputs(output_index) else {
                    break;
                };
                let Ok(desc) = output.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1()) else {
                    continue;
                };
                if !desc.AttachedToDesktop.as_bool() || monitor.is_some_and(|m| desc.Monitor != m) {
                    continue;
                }
                if desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G10_NONE_P709
                    || desc.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020
                {
                    return Ok(Some((adapter, desc.DeviceName)));
                }
                if monitor.is_some() {
                    return Ok(None);
                }
            }
        }
    }
    if monitor.is_some() {
        return Err(error(tr!(display_color_space_query_failed)));
    }
    Ok(None)
}

pub(super) struct DpiScope(DPI_AWARENESS_CONTEXT);

impl DpiScope {
    pub(super) fn enter() -> Self {
        Self(unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) })
    }
}

impl Drop for DpiScope {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
}

pub(super) fn control_bounds(handle: isize) -> Result<Bounds, CaptureError> {
    let _dpi = DpiScope::enter();
    let hwnd = HWND(handle as *mut _);
    let mut r = RECT::default();
    unsafe {
        // A child can keep WS_VISIBLE when its containing window is minimized
        // or on another virtual desktop. BitBlt would read unrelated pixels.
        let root = GetAncestor(hwnd, GA_ROOT);
        if root.0.is_null()
            || !IsWindowVisible(hwnd).as_bool()
            || IsIconic(root).as_bool()
            || windows_selection::cloaked(root)
        {
            if !IsWindow(Some(hwnd)).as_bool() {
                return Err(CaptureError::SourceClosed);
            }
            return Err(error(tr!(capture_control_not_visible)));
        }
        GetWindowRect(hwnd, &mut r).map_err(error)?;
        if MonitorFromRect(&r, MONITOR_DEFAULTTONULL).is_invalid() {
            return Err(error(tr!(the_control_is_off_screen)));
        }
    }
    Bounds::new(
        r.left,
        r.top,
        (r.right - r.left) as u32,
        (r.bottom - r.top) as u32,
    )
}

pub(super) fn snapshot(
    source: &Source,
    region: Option<[u32; 4]>,
    cursor: bool,
) -> Result<Frame, CaptureError> {
    let _dpi = DpiScope::enter();
    let bounds = source.bounds()?.crop(region)?;
    let buffers = FrameBufferPool::new(0);
    if let Source::Window(id) = source {
        let stream = CaptureSession::open(*id, true, region, cursor, 60)?;
        return stream
            .read(Duration::from_secs(3), &buffers)?
            .ok_or_else(|| error(tr!(capture_window_no_frame)));
    }
    Dib::new(bounds, cursor)?.capture(bounds, &buffers)
}

pub(super) enum Stream {
    Desktop(Dib, Bounds),
    Graphics(CaptureSession),
}

impl Stream {
    pub(super) fn open(
        source: &Source,
        region: Option<[u32; 4]>,
        cursor: bool,
        fps: u32,
        _: &FrameBufferPool,
    ) -> Result<Self, CaptureError> {
        let _dpi = DpiScope::enter();
        let bounds = source.bounds()?.crop(region)?;
        match source {
            Source::Window(id) => {
                return Ok(Self::Graphics(CaptureSession::open(
                    *id, true, region, cursor, fps,
                )?));
            }
            Source::Screen(m) => {
                // If the machine or session lacks WGC, capture the physical screen rectangle directly.
                if let Ok(live) =
                    CaptureSession::open(m.id().map_err(error)?, false, region, cursor, fps)
                {
                    return Ok(Self::Graphics(live));
                }
            }
            _ => {}
        }
        Ok(Self::Desktop(Dib::new(bounds, cursor)?, bounds))
    }

    pub(super) fn next(
        &self,
        source: &Source,
        region: Option<[u32; 4]>,
        timeout: Duration,
        buffers: &FrameBufferPool,
    ) -> Result<Option<Frame>, CaptureError> {
        match self {
            Self::Graphics(session) => session.read(timeout, buffers),
            Self::Desktop(capture, bounds) => {
                let current = match source {
                    Source::Control(_) => source.bounds()?.crop(region)?,
                    _ => *bounds,
                };
                if (current.width, current.height) != (bounds.width, bounds.height) {
                    return Err(error(tr!(capture_control_resized)));
                }
                capture.capture(current, buffers).map(Some)
            }
        }
    }
}

// One top-down DIB per recording, with a persistent desktop DC and a single
// BitBlt even for a rectangle straddling two displays or the zero coordinate.
#[derive(Default)]
pub(super) struct Dib {
    screen: HDC,
    memory: HDC,
    bitmap: HBITMAP,
    previous: HGDIOBJ,
    pixels: *mut u8,
    cursor: bool,
}

impl Dib {
    fn new(bounds: Bounds, cursor: bool) -> Result<Self, CaptureError> {
        let mut dib = Self {
            cursor,
            ..Self::default()
        };
        unsafe {
            dib.screen = GetDC(None);
            if dib.screen.is_invalid() {
                return Err(error(tr!(cannot_access_the_desktop)));
            }
            dib.memory = CreateCompatibleDC(Some(dib.screen));
            if dib.memory.is_invalid() {
                return Err(error(tr!(capture_context_creation_failed)));
            }
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: bounds.width as i32,
                    biHeight: -(bounds.height as i32),
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels = std::ptr::null_mut();
            dib.bitmap = CreateDIBSection(
                Some(dib.screen),
                &info,
                DIB_RGB_COLORS,
                &mut pixels,
                None,
                0,
            )
            .map_err(error)?;
            dib.pixels = pixels.cast();
            dib.previous = SelectObject(dib.memory, dib.bitmap.into());
            if dib.previous.is_invalid() {
                return Err(error(tr!(capture_buffer_binding_failed)));
            }
        }
        Ok(dib)
    }

    fn draw_cursor(&self, bounds: Bounds) {
        let mut cursor = CURSORINFO {
            cbSize: size_of::<CURSORINFO>() as u32,
            ..Default::default()
        };
        unsafe {
            if GetCursorInfo(&mut cursor).is_err() || cursor.flags != CURSOR_SHOWING {
                return;
            }
            let mut icon = ICONINFO::default();
            let handle = HICON(cursor.hCursor.0);
            if GetIconInfo(handle, &mut icon).is_err() {
                return;
            }
            let _ = DrawIconEx(
                self.memory,
                cursor.ptScreenPos.x - bounds.x - icon.xHotspot as i32,
                cursor.ptScreenPos.y - bounds.y - icon.yHotspot as i32,
                handle,
                0,
                0,
                0,
                None,
                DI_NORMAL,
            );
            for bmp in [icon.hbmColor, icon.hbmMask] {
                if !bmp.is_invalid() {
                    let _ = DeleteObject(bmp.into());
                }
            }
        }
    }

    fn capture(&self, bounds: Bounds, buffers: &FrameBufferPool) -> Result<Frame, CaptureError> {
        let _dpi = DpiScope::enter();
        let len = bounds.width as usize * bounds.height as usize * 4;
        let mut pixels = buffers.take(len);
        unsafe {
            BitBlt(
                self.memory,
                0,
                0,
                bounds.width as i32,
                bounds.height as i32,
                Some(self.screen),
                bounds.x,
                bounds.y,
                SRCCOPY | CAPTUREBLT,
            )
            .map_err(error)?;
            if self.cursor {
                self.draw_cursor(bounds);
            }
            if !GdiFlush().as_bool() {
                return Err(error(tr!(desktop_pixel_read_failed)));
            }
            // The selected 32-bit DIB has no row padding. The caller enforces
            // unchanged dimensions and the DC stays alive until this copy ends.
            append_rgba(
                &mut pixels,
                std::slice::from_raw_parts(self.pixels, len),
                true,
            );
        }
        Ok(Frame::new(bounds.width, bounds.height, pixels))
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            if !self.previous.is_invalid() {
                let _ = SelectObject(self.memory, self.previous);
            }
            if !self.bitmap.is_invalid() {
                let _ = DeleteObject(self.bitmap.into());
            }
            if !self.memory.is_invalid() {
                let _ = DeleteDC(self.memory);
            }
            if !self.screen.is_invalid() {
                let _ = ReleaseDC(None, self.screen);
            }
        }
    }
}

// Copy and swizzle together to avoid reading and writing the entire RGBA
// buffer twice. The DIB's unused fourth byte must not become transparency.
fn append_rgba(output: &mut Vec<u8>, bgra: &[u8], opaque: bool) {
    let (src, _) = bgra.as_chunks::<4>();
    let len = src.len() * 4;
    let dst = &mut output.spare_capacity_mut()[..len];
    let dst = dst.as_chunks_mut::<4>().0;
    #[cfg(target_arch = "x86_64")]
    let done = if src.len() >= 8 && std::is_x86_feature_detected!("avx2") {
        unsafe {
            if opaque {
                swizzle_avx2::<true>(src, dst)
            } else {
                swizzle_avx2::<false>(src, dst)
            }
        }
    } else {
        0
    };
    #[cfg(not(target_arch = "x86_64"))]
    let done = 0;
    for (src, dst) in src[done..].iter().zip(&mut dst[done..]) {
        write_rgba(src, dst, opaque);
    }
    // Both slices have exactly src.len() complete pixels, all initialized above.
    unsafe {
        output.set_len(output.len() + len);
    }
}

// WGC windows are premultiplied. Convert before any filtering or blending.
#[inline]
fn write_rgba(&[b, g, r, a]: &[u8; 4], dst: &mut [std::mem::MaybeUninit<u8>; 4], opaque: bool) {
    let pixel = if opaque || a == 255 {
        [r, g, b, 255]
    } else if a == 0 {
        [0; 4]
    } else {
        let alpha = u32::from(a);
        let straight = |v: u8| ((u32::from(v) * 255 + alpha / 2) / alpha).min(255) as u8;
        [straight(r), straight(g), straight(b), a]
    };
    *dst = pixel.map(std::mem::MaybeUninit::new);
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn swizzle_avx2<const OPAQUE: bool>(
    src: &[[u8; 4]],
    dst: &mut [[std::mem::MaybeUninit<u8>; 4]],
) -> usize {
    use std::arch::x86_64::*;
    // vpshufb indexes each 128-bit lane independently.
    let order = _mm256_setr_epi8(
        2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15, 2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11,
        14, 13, 12, 15,
    );
    let alpha = _mm256_set1_epi32(0xff00_0000u32 as i32);
    let chunks = src.as_chunks::<8>().0;
    for (input, output) in chunks.iter().zip(dst.as_chunks_mut::<8>().0) {
        // Both chunks are exactly 32 bytes. Mapped rows may be unaligned.
        unsafe {
            let pixels = _mm256_loadu_si256(input.as_ptr().cast());
            if !OPAQUE && _mm256_testc_si256(pixels, alpha) == 0 {
                if _mm256_testz_si256(pixels, alpha) != 0 {
                    _mm256_storeu_si256(output.as_mut_ptr().cast(), _mm256_setzero_si256());
                } else {
                    for (src, dst) in input.iter().zip(output) {
                        write_rgba(src, dst, false);
                    }
                }
                continue;
            }
            let rgba = _mm256_or_si256(_mm256_shuffle_epi8(pixels, order), alpha);
            _mm256_storeu_si256(output.as_mut_ptr().cast(), rgba);
        }
    }
    chunks.len() * 8
}

// Keep a single pending GPU surface. During pause or slow encoding the callback
// can replace stale surfaces without reading them back to system memory.
#[derive(Default)]
struct LatestFrame {
    slot: Mutex<FrameSlot>,
    ready: Condvar,
}

#[derive(Default)]
struct FrameSlot {
    frame: Option<Result<Direct3D11CaptureFrame, CaptureError>>,
    rendered: bool,
}

impl LatestFrame {
    fn publish(&self, frame: Result<Direct3D11CaptureFrame, CaptureError>) {
        let mut slot = self.slot.lock().unwrap();
        if matches!(slot.frame, Some(Err(_))) {
            drop(slot);
            if let Ok(unused) = frame {
                let _ = unused.Close();
            }
            return;
        }
        let previous = slot.frame.replace(frame);
        slot.rendered = false;
        drop(slot);
        self.ready.notify_one();
        if let Some(Ok(stale)) = previous {
            let _ = stale.Close();
        }
    }

    fn take(&self, timeout: Duration) -> Result<Option<Direct3D11CaptureFrame>, CaptureError> {
        let (mut slot, _) = self
            .ready
            .wait_timeout_while(self.slot.lock().unwrap(), timeout, |slot| {
                slot.frame.is_none()
            })
            .unwrap();
        slot.frame.take().transpose()
    }

    fn changed(&self, timeout: Duration) -> Result<bool, CaptureError> {
        let (mut slot, _) = self
            .ready
            .wait_timeout_while(self.slot.lock().unwrap(), timeout, |slot| {
                slot.frame.is_none() || slot.rendered
            })
            .unwrap();
        if let Some(Err(cause)) = slot.frame.take_if(|frame| frame.is_err()) {
            return Err(cause);
        }
        Ok(slot.frame.is_some() && !slot.rendered)
    }

    // HDR overlays may change on a static desktop. Return the original WGC
    // frame to the same slot, so a newer surface can always replace it even
    // while paused. Never pin a second surface outside the two-buffer pool.
    fn retain_for_redraw(&self, frame: Direct3D11CaptureFrame) {
        let mut slot = self.slot.lock().unwrap();
        if slot.frame.is_some() {
            drop(slot);
            let _ = frame.Close();
        } else {
            slot.frame = Some(Ok(frame));
            slot.rendered = true;
        }
    }
}

struct CaptureItem {
    id: u32,
    window: bool,
    region: Option<[u32; 4]>,
}

pub(super) struct CaptureSession<S = ID3D11Resource> {
    item: GraphicsCaptureItem,
    pool: Direct3D11CaptureFramePool,
    session: GraphicsCaptureSession,
    arrived_token: i64,
    closed_token: i64,
    latest: Arc<LatestFrame>,
    context: ID3D11DeviceContext,
    staging: S,
    area: Bounds,
    started: Instant,
    window: bool,
}

impl CaptureSession {
    fn open(
        id: u32,
        window: bool,
        region: Option<[u32; 4]>,
        cursor: bool,
        fps: u32,
    ) -> Result<Self, CaptureError> {
        Self::start(
            CaptureItem { id, window, region },
            cursor,
            Some(fps),
            None,
            DirectXPixelFormat::B8G8R8A8UIntNormalized,
            |device, area| Self::staging_texture(device, area, DXGI_FORMAT_B8G8R8A8_UNORM),
        )
    }

    fn staging_texture(
        device: &ID3D11Device,
        area: Bounds,
        format: DXGI_FORMAT,
    ) -> Result<ID3D11Resource, CaptureError> {
        let mut staging = None;
        let desc = D3D11_TEXTURE2D_DESC {
            Width: area.width,
            Height: area.height,
            MipLevels: 1,
            ArraySize: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            ..Default::default()
        };
        unsafe {
            device
                .CreateTexture2D(&desc, None, Some(&mut staging))
                .map_err(error)?;
        }
        staging
            .ok_or_else(|| error(tr!(capture_texture_creation_failed)))?
            .cast()
            .map_err(error)
    }
}

fn d3d_device(
    adapter: Option<&IDXGIAdapter>,
    driver: D3D_DRIVER_TYPE,
) -> Result<ID3D11Device, CaptureError> {
    let mut device = None;
    unsafe {
        D3D11CreateDevice(
            adapter,
            driver,
            HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            None,
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            None,
        )
        .map_err(error)?;
    }
    device.ok_or_else(|| error(tr!(direct3d_device_creation_failed)))
}

impl<S> CaptureSession<S> {
    fn start(
        source: CaptureItem,
        cursor: bool,
        fps: Option<u32>,
        adapter: Option<&IDXGIAdapter>,
        format: DirectXPixelFormat,
        prepare: impl FnOnce(&ID3D11Device, Bounds) -> Result<S, CaptureError>,
    ) -> Result<Self, CaptureError> {
        let CaptureItem { id, window, region } = source;
        let interop =
            factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>().map_err(error)?;
        let item: GraphicsCaptureItem = unsafe {
            if window {
                interop.CreateForWindow(HWND(id as usize as *mut _))
            } else {
                interop.CreateForMonitor(HMONITOR(id as usize as *mut _))
            }
        }
        .map_err(error)?;
        let size = item.Size().map_err(error)?;
        let area = Bounds::new(0, 0, size.Width as u32, size.Height as u32)?.crop(region)?;
        let driver = if adapter.is_some() {
            D3D_DRIVER_TYPE_UNKNOWN
        } else {
            D3D_DRIVER_TYPE_HARDWARE
        };
        let device = d3d_device(adapter, driver)?;
        let staging = prepare(&device, area)?;
        let dxgi = device.cast::<IDXGIDevice>().map_err(error)?;
        let context = unsafe { device.GetImmediateContext().map_err(error)? };
        let d3d: IDirect3DDevice = unsafe {
            CreateDirect3D11DeviceFromDXGIDevice(&dxgi)
                .map_err(error)?
                .cast()
                .map_err(error)?
        };
        // A single-shot readback consumes only the first surface. Continuous
        // capture needs a second surface while the previous frame is mapped.
        let surfaces = if fps.is_some() { 2 } else { 1 };
        let pool = Direct3D11CaptureFramePool::CreateFreeThreaded(&d3d, format, surfaces, size)
            .map_err(error)?;
        let session = pool.CreateCaptureSession(&item).map_err(error)?;
        // Older Windows versions do not expose all optional session controls.
        let _ = session.SetIsBorderRequired(false);
        // A monitor can fall back to BitBlt when WGC cannot hide the pointer.
        // Keeping the system cursor would also duplicate a smoothed cursor.
        let cursor_result = session.SetIsCursorCaptureEnabled(cursor);
        if !window && !cursor {
            cursor_result.map_err(error)?;
        }
        // Leave a little headroom for compositor jitter around the encoder clock.
        if let Some(fps) = fps {
            let _ = session.SetMinUpdateInterval(
                Duration::from_nanos(900_000_000 / u64::from(fps.max(1))).into(),
            );
        }
        let latest = Arc::new(LatestFrame::default());
        let lost = latest.clone();
        let closed_token = item
            .Closed(
                &TypedEventHandler::<GraphicsCaptureItem, IInspectable>::new(move |_, _| {
                    lost.publish(Err(CaptureError::SourceClosed));
                    Ok(())
                }),
            )
            .map_err(error)?;
        let incoming = latest.clone();
        let arrived_token = pool
            .FrameArrived(
                &TypedEventHandler::<Direct3D11CaptureFramePool, IInspectable>::new(
                    move |sender, _| {
                        if let Some(sender) = sender.as_ref() {
                            match sender.TryGetNextFrame() {
                                // WinRT represents an empty frame pool as a successful null pointer.
                                Err(e) if e.code() == windows::core::Error::empty().code() => {}
                                frame => incoming.publish(frame.map_err(error)),
                            }
                        }
                        Ok(())
                    },
                ),
            )
            .map_err(error)?;
        let capture = Self {
            item,
            pool,
            session,
            arrived_token,
            closed_token,
            latest,
            context,
            staging,
            area,
            started: Instant::now(),
            window,
        };
        capture.session.StartCapture().map_err(error)?;
        Ok(capture)
    }

    fn with_frame<T>(
        &self,
        timeout: Duration,
        convert: impl FnOnce(&ID3D11Texture2D, &D3D11_BOX) -> Result<T, CaptureError>,
    ) -> Result<Option<T>, CaptureError> {
        let Some(current) = self.latest.take(timeout)? else {
            return Ok(None);
        };
        let result = self
            .surface(&current)
            .and_then(|(texture, area)| convert(&texture, &area));
        let _ = current.Close();
        result.map(Some)
    }

    fn surface(
        &self,
        frame: &Direct3D11CaptureFrame,
    ) -> Result<(ID3D11Texture2D, D3D11_BOX), CaptureError> {
        let size = frame.ContentSize().map_err(error)?;
        let Bounds {
            x,
            y,
            width,
            height,
        } = self.area;
        let bounds = D3D11_BOX {
            left: x as u32,
            top: y as u32,
            right: x as u32 + width,
            bottom: y as u32 + height,
            front: 0,
            back: 1,
        };
        if size.Width < bounds.right as i32 || size.Height < bounds.bottom as i32 {
            return Err(error(tr!(recording_selection_outside_resized_source)));
        }
        let access = frame
            .Surface()
            .map_err(error)?
            .cast::<IDirect3DDxgiInterfaceAccess>()
            .map_err(error)?;
        let texture: ID3D11Texture2D = unsafe { access.GetInterface().map_err(error)? };
        Ok((texture, bounds))
    }
}

impl CaptureSession {
    fn read(
        &self,
        timeout: Duration,
        buffers: &FrameBufferPool,
    ) -> Result<Option<Frame>, CaptureError> {
        self.with_frame(timeout, |texture, bounds| {
            let Bounds { width, height, .. } = self.area;
            // ID3D11Texture2D inherits ID3D11Resource. Borrow it directly instead
            // of making another QueryInterface call for every captured frame.
            let source: &ID3D11Resource = texture;
            let row = width as usize * 4;
            let mut pixels = buffers.take(row * height as usize);
            let mut map = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                self.context.CopySubresourceRegion(
                    Some(&self.staging),
                    0,
                    0,
                    0,
                    0,
                    Some(source),
                    0,
                    Some(bounds),
                );
                self.context
                    .Map(Some(&self.staging), 0, D3D11_MAP_READ, 0, Some(&mut map))
                    .map_err(error)?;
                // The same staging texture is reused every frame. RowPitch may have
                // padding, but only pixels from the requested rectangle are copied.
                let ptr = map.pData.cast::<u8>();
                if map.RowPitch as usize == row {
                    append_rgba(
                        &mut pixels,
                        std::slice::from_raw_parts(ptr, row * height as usize),
                        !self.window,
                    );
                } else {
                    for i in 0..height as usize {
                        append_rgba(
                            &mut pixels,
                            std::slice::from_raw_parts(ptr.add(i * map.RowPitch as usize), row),
                            !self.window,
                        );
                    }
                }
                self.context.Unmap(Some(&self.staging), 0);
            }
            Ok(Frame::new_at(width, height, pixels, self.started.elapsed()))
        })
    }
}

impl<S> Drop for CaptureSession<S> {
    fn drop(&mut self) {
        let _ = self.item.RemoveClosed(self.closed_token);
        let _ = self.pool.RemoveFrameArrived(self.arrived_token);
        self.latest.publish(Err(error(tr!(recording_ended))));
        let _ = self.session.Close();
        let _ = self.pool.Close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn d3d_rows_restore_straight_alpha_and_dib_rows_force_opaque() {
        // Opaque and transparent vector blocks, a mixed block and a scalar tail.
        let mut bgra = [5, 9, 20, 255].repeat(8);
        bgra.extend_from_slice(&[0; 32]);
        bgra.extend_from_slice(&[10, 30, 50, 255, 32, 64, 128, 128].repeat(4));
        bgra.extend_from_slice(&[17, 0, 1, 0, 40, 50, 65, 64]);
        let mut rgba = Vec::with_capacity(bgra.len() * 2);
        append_rgba(&mut rgba, &bgra, false);
        append_rgba(&mut rgba, &bgra, true);
        let (window, screen) = rgba.split_at(bgra.len());
        assert_eq!(&window[..32], &[20, 9, 5, 255].repeat(8));
        assert_eq!(&window[32..64], &[0; 32]);
        assert_eq!(
            &window[64..96],
            &[50, 30, 10, 255, 255, 128, 64, 128].repeat(4)
        );
        assert_eq!(&window[96..], &[0, 0, 0, 0, 255, 199, 159, 64]);
        for (&[b, g, r, _], dest) in bgra.as_chunks::<4>().0.iter().zip(screen.chunks_exact(4)) {
            assert_eq!(dest, &[r, g, b, 255]);
        }
    }
}
