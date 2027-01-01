pub use ritsukage_capture_core::CaptureError;
use ritsukage_frame_core::{FrameGeometry, FramePool, PooledFrame};
use ritsukage_locale::tr;
use serde::{Deserialize, Serialize};
#[cfg(any(windows, target_os = "macos"))]
pub use xcap::HdrImage;
#[cfg(any(windows, target_os = "macos"))]
pub type HdrSnapshot = (HdrImage, Option<Vec<u8>>);
#[cfg(windows)]
mod windows_actions;
#[cfg(windows)]
mod windows_selection;
#[cfg(target_os = "macos")]
pub use platform::{controls_access, controls_at, selected_files, window_details};
#[cfg(target_os = "linux")]
pub use platform::{freeze_cursor, toggle_topmost_at_pointer, x11_frame_extents, FrozenCursor};
#[cfg(windows)]
pub use windows_actions::{drag_file, selected_files, toggle_topmost_at_pointer};
#[cfg(windows)]
pub use windows_selection::{selection_monitors, selection_windows, window_details};
#[cfg(not(windows))]
pub use {monitor_details as selection_monitors, window_details as selection_windows};

#[cfg(target_os = "linux")]
pub fn selected_files() -> Result<Vec<std::path::PathBuf>, String> {
    Err(tr!(linux_drag_files_to_pin).into())
}

#[cfg(target_os = "macos")]
pub fn toggle_topmost_at_pointer() -> Result<bool, String> {
    Err(tr!(macos_always_on_top_unsupported).into())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CaptureSource {
    Screen,
    Window,
    Control,
    Region,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlatformCapabilities {
    pub screen: bool,
    pub window: bool,
    pub control: bool,
    pub hdr: bool,
    pub cursor: bool,
}
pub trait PlatformCaptureBackend: Send {
    fn capabilities(&self) -> PlatformCapabilities;
    fn start(
        &mut self,
        source: CaptureSource,
        geometry: FrameGeometry,
        pool: FramePool,
    ) -> Result<(), CaptureError>;
    fn next_frame(&mut self) -> Result<Option<PooledFrame>, CaptureError>;
    fn stop(&mut self);
}
use image::RgbaImage;
#[cfg(target_os = "linux")]
use platform::FrameBufferPool;
#[cfg(target_os = "linux")]
pub use platform::{monitor_details, window_details, Frame};
use ritsukage_frame_core::PixelFormat;
use std::time::Duration;
#[cfg(not(target_os = "linux"))]
use xcap::{Frame, FrameBufferPool, Monitor};
#[cfg(windows)]
type Window = u32;
#[cfg(target_os = "linux")]
type Monitor = MonitorInfo;
#[cfg(any(target_os = "linux", target_os = "macos"))]
type Window = WindowInfo;

#[cfg(windows)]
#[path = "win.rs"]
mod platform;
#[cfg(windows)]
pub use platform::{HdrFrame, HdrImageSource, HdrLiveSource, HdrRenderer};
#[cfg(target_os = "macos")]
#[path = "mac.rs"]
mod platform;
#[cfg(target_os = "linux")]
#[path = "linux.rs"]
mod platform;
#[cfg(target_os = "linux")]
pub type LinuxLiveSource = LiveSource;

pub fn backend_name() -> &'static str {
    if cfg!(windows) {
        "Windows Graphics Capture / GDI"
    } else if cfg!(target_os = "macos") {
        "ScreenCaptureKit / CoreGraphics"
    } else {
        "X11 / Wayland portal"
    }
}

/// Query HDR availability without capturing a frame or opening a picker.
/// The capture backend checks the selected display again at capture time.
pub fn hdr_supported() -> bool {
    #[cfg(any(windows, target_os = "macos"))]
    return platform::hdr_supported();
    #[cfg(target_os = "linux")]
    false
}

pub fn capabilities() -> PlatformCapabilities {
    let screen = portal_session() || monitor_details().is_ok_and(|v| !v.is_empty());
    PlatformCapabilities {
        screen,
        window: portal_session() || windows().is_ok_and(|v| !v.is_empty()),
        control: cfg!(windows) && screen,
        hdr: screen && hdr_supported(),
        cursor: screen,
    }
}

/// Coordinates are physical pixels on Windows/X11, display points on macOS.
/// A display above or to the left of the primary retains its negative origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MonitorInfo {
    pub id: u32,
    pub name: String,
    pub friendly_name: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f32,
    pub rotation_degrees: f32,
    pub refresh_hz: f32,
    pub primary: bool,
}

/// Enumerate displays in the same coordinate system as Target.desktop_region.
#[cfg(not(target_os = "linux"))]
pub fn monitor_details() -> Result<Vec<MonitorInfo>, CaptureError> {
    #[cfg(target_os = "macos")]
    let can_read_name = platform::is_main_thread();
    #[cfg(windows)]
    let can_read_name = true;
    Monitor::all()
        .map_err(error)?
        .into_iter()
        .map(|monitor| {
            let name = monitor.name().map_err(error)?;
            // xcap uses AppKit's NSScreen for the friendly name on macOS.
            let friendly_name = if can_read_name {
                monitor.friendly_name().unwrap_or_else(|_| name.clone())
            } else {
                name.clone()
            };
            Ok(MonitorInfo {
                id: monitor.id().map_err(error)?,
                name,
                friendly_name,
                x: monitor.x().map_err(error)?,
                y: monitor.y().map_err(error)?,
                width: monitor.width().map_err(error)?,
                height: monitor.height().map_err(error)?,
                scale_factor: monitor.scale_factor().unwrap_or(1.0),
                rotation_degrees: monitor.rotation().unwrap_or_default(),
                refresh_hz: monitor.frequency().unwrap_or_default(),
                primary: monitor.is_primary().map_err(error)?,
            })
        })
        .collect()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowInfo {
    pub id: u32,
    pub pid: u32,
    pub app_name: String,
    pub title: String,
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub minimized: bool,
    pub maximized: bool,
    pub focused: bool,
}

/// Resolve the deepest visible Win32 window under a physical desktop point.
/// The returned handle can be passed as `Target.control`. No message is sent
/// to the target process, so a hung application cannot block hit testing.
#[cfg(windows)]
pub fn control_at_point(x: i32, y: i32) -> Result<Option<isize>, CaptureError> {
    let _dpi = platform::DpiScope::enter();
    use windows::Win32::{
        Foundation::POINT,
        UI::WindowsAndMessaging::{IsWindowVisible, WindowFromPoint},
    };
    let handle = unsafe { WindowFromPoint(POINT { x, y }) };
    if handle.0.is_null() {
        return Ok(None);
    }
    let visible = unsafe { IsWindowVisible(handle).as_bool() };
    Ok(visible.then_some(handle.0 as isize))
}

/// Read the current physical cursor location for cursor overlays and click
/// markers. Coordinates use the virtual desktop space and therefore may be
/// negative on a monitor positioned left or above the primary display.
#[cfg(windows)]
pub fn cursor_position() -> Result<(i32, i32), CaptureError> {
    use windows::Win32::{Foundation::POINT, UI::WindowsAndMessaging::GetPhysicalCursorPos};
    let mut point = POINT::default();
    unsafe { GetPhysicalCursorPos(&mut point).map_err(error)? };
    Ok((point.x, point.y))
}

#[cfg(not(windows))]
pub fn cursor_position() -> Result<(i32, i32), CaptureError> {
    platform::cursor_position()
}

#[cfg(not(windows))]
pub fn control_at_point(_: i32, _: i32) -> Result<Option<isize>, CaptureError> {
    Err(error(tr!(control_lookup_requires_windows)))
}

#[cfg(any(windows, target_os = "macos"))]
pub fn capture_primary_hdr() -> Result<xcap::HdrCapture, CaptureError> {
    Target::default().snapshot_hdr()
}

#[cfg(not(any(windows, target_os = "macos")))]
pub fn capture_primary_hdr() -> Result<(), CaptureError> {
    Err(error(tr!(hdr_capture_unsupported_platform)))
}

#[derive(Default, Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Target {
    pub monitor: Option<u32>,
    pub window: Option<u32>,
    pub control: Option<isize>,
    pub region: Option<[u32; 4]>,
    pub cursor: bool,
    /// Optional desktop-pixel rectangle. This is signed to support monitors
    /// positioned left or above the primary display. `region` remains for
    /// source-local rectangles used by existing task files.
    #[serde(default)]
    pub desktop_region: Option<[i32; 4]>,
}
fn error(e: impl std::fmt::Display) -> CaptureError {
    CaptureError::Source(e.to_string())
}

pub fn monitors() -> Result<Vec<(u32, String)>, CaptureError> {
    Ok(monitor_details()?
        .into_iter()
        .map(|m| (m.id, m.name))
        .collect())
}
pub fn windows() -> Result<Vec<(u32, String)>, CaptureError> {
    #[cfg(windows)]
    return Ok(windows_selection::enumerate(true)?
        .into_iter()
        .map(|w| (w.id, w.title))
        .collect());
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    return Ok(window_details()?
        .into_iter()
        .filter(|w| !w.title.is_empty())
        .map(|w| (w.id, w.title))
        .collect());
}

/// Return true when the compositor must provide the source picker itself.
pub fn portal_session() -> bool {
    cfg!(target_os = "linux")
        && (std::env::var_os("WAYLAND_DISPLAY").is_some()
            || std::env::var("XDG_SESSION_TYPE").is_ok_and(|s| s.eq_ignore_ascii_case("wayland")))
}

/// The same ceiling as the original recorder, checked before any allocation.
fn check_size(width: u32, height: u32) -> Result<(), CaptureError> {
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > 512 * 1024 * 1024 / 4 {
        return Err(error(tr!(capture_selection_invalid_size)));
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Bounds {
    x: i32,
    y: i32,
    width: u32,
    height: u32,
}

impl Bounds {
    fn new(x: i32, y: i32, width: u32, height: u32) -> Result<Self, CaptureError> {
        check_size(width, height)?;
        if x.checked_add_unsigned(width).is_none() || y.checked_add_unsigned(height).is_none() {
            return Err(error(tr!(capture_selection_invalid_coordinates)));
        }
        Ok(Self {
            x,
            y,
            width,
            height,
        })
    }

    fn desktop([x, y, width, height]: [i32; 4]) -> Result<Self, CaptureError> {
        Self::new(
            x,
            y,
            width.try_into().map_err(error)?,
            height.try_into().map_err(error)?,
        )
    }

    fn screen(m: &Monitor) -> Result<Self, CaptureError> {
        #[cfg(target_os = "linux")]
        return Self::new(m.x, m.y, m.width, m.height);
        #[cfg(windows)]
        return windows_selection::screen_bounds(m);
        #[cfg(target_os = "macos")]
        Self::new(
            m.x().map_err(error)?,
            m.y().map_err(error)?,
            m.width().map_err(error)?,
            m.height().map_err(error)?,
        )
    }

    fn crop(self, region: Option<[u32; 4]>) -> Result<Self, CaptureError> {
        let Some([x, y, width, height]) = region else {
            return Ok(self);
        };
        if x.saturating_add(width) > self.width || y.saturating_add(height) > self.height {
            return Err(error(tr!(capture_selection_outside_frame)));
        }
        Self::new(self.x + x as i32, self.y + y as i32, width, height)
    }

    fn intersection(self, b: Self) -> Option<Self> {
        let x = self.x.max(b.x);
        let y = self.y.max(b.y);
        let right = (self.x + self.width as i32).min(b.x + b.width as i32);
        let bottom = (self.y + self.height as i32).min(b.y + b.height as i32);
        if right <= x || bottom <= y {
            return None;
        }
        Some(Self {
            x,
            y,
            width: (right - x) as u32,
            height: (bottom - y) as u32,
        })
    }

    fn relative_to(self, outer: Self) -> [u32; 4] {
        [
            (self.x - outer.x) as u32,
            (self.y - outer.y) as u32,
            self.width,
            self.height,
        ]
    }
}

enum Source {
    Screen(Monitor),
    Window(Window),
    #[cfg(windows)]
    Control(isize),
    Desktop(Bounds),
    #[cfg(target_os = "linux")]
    Portal {
        window: bool,
        desktop: Option<Bounds>,
    },
}

impl Source {
    fn bounds(&self) -> Result<Bounds, CaptureError> {
        match self {
            Self::Screen(m) => Bounds::screen(m),
            #[cfg(windows)]
            Self::Window(id) => windows_selection::window_bounds(*id),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            Self::Window(w) => {
                if w.minimized {
                    return Err(error(tr!(capture_window_minimized)));
                }
                Bounds::new(w.x, w.y, w.width, w.height)
            }
            #[cfg(windows)]
            Self::Control(handle) => platform::control_bounds(*handle),
            Self::Desktop(bounds) => Ok(*bounds),
            #[cfg(target_os = "linux")]
            Self::Portal { desktop, .. } => {
                desktop.ok_or_else(|| error(tr!(wayland_source_position_from_picker)))
            }
        }
    }
}

impl Target {
    /// Bounding rectangle including the local crop, in virtual desktop units.
    pub fn bounds(self) -> Result<[i32; 4], CaptureError> {
        let bounds = self.resolve()?.bounds()?.crop(self.region)?;
        Ok([
            bounds.x,
            bounds.y,
            bounds.width as i32,
            bounds.height as i32,
        ])
    }

    pub fn desktop_origin(self) -> Result<(i32, i32), CaptureError> {
        let [x, y, ..] = self.bounds()?;
        Ok((x, y))
    }

    fn resolve(self) -> Result<Source, CaptureError> {
        let desktop = self.desktop_region.map(Bounds::desktop).transpose()?;
        #[cfg(target_os = "linux")]
        if portal_session() {
            return Ok(Source::Portal {
                window: self.window.is_some() && desktop.is_none(),
                desktop,
            });
        }
        if let Some(bounds) = desktop {
            // Crossing a gap is allowed, but an entirely off-screen request isn't.
            #[cfg(windows)]
            let visible = windows_selection::intersects_display(bounds.crop(self.region)?);
            #[cfg(not(windows))]
            let visible = {
                let mut visible = false;
                for monitor in monitor_details()? {
                    let area = Bounds::new(monitor.x, monitor.y, monitor.width, monitor.height)?;
                    if bounds.intersection(area).is_some() {
                        visible = true;
                        break;
                    }
                }
                visible
            };
            if !visible {
                return Err(error(tr!(desktop_selection_outside_displays)));
            }
            return Ok(Source::Desktop(bounds));
        }
        if let Some(_handle) = self.control {
            #[cfg(windows)]
            return Ok(Source::Control(_handle));
            #[cfg(not(windows))]
            return Err(error(tr!(windows_control_handle_required)));
        }
        if let Some(id) = self.window {
            #[cfg(windows)]
            return Ok(Source::Window(id));
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            return window_details()?
                .into_iter()
                .find(|w| w.id == id)
                .map(Source::Window)
                .ok_or_else(|| error(tr!(the_window_has_closed)));
        }
        self.display().map(Source::Screen)
    }

    #[cfg(target_os = "linux")]
    fn display(self) -> Result<Monitor, CaptureError> {
        monitor_details()?
            .into_iter()
            .find(|m| self.monitor.map_or(m.primary, |id| id == m.id))
            .ok_or_else(|| error(tr!(capture_display_not_found)))
    }

    #[cfg(not(target_os = "linux"))]
    fn display(self) -> Result<Monitor, CaptureError> {
        // The primary Windows display contains the desktop origin.
        #[cfg(windows)]
        if self.monitor.is_none() {
            return Monitor::from_point(0, 0).map_err(error);
        }
        let mut monitors = Monitor::all().map_err(error)?;
        let index = match self.monitor {
            Some(id) => monitors
                .iter()
                .position(|m| m.id().ok() == Some(id))
                .ok_or_else(|| error(tr!(capture_display_not_found)))?,
            None if monitors.is_empty() => return Err(error(tr!(no_displays_available))),
            None => monitors
                .iter()
                .position(|m| m.is_primary().unwrap_or(false))
                .unwrap_or(0),
        };
        Ok(monitors.swap_remove(index))
    }

    pub fn snapshot(self) -> Result<RgbaImage, CaptureError> {
        let source = self.resolve()?;
        let frame = platform::snapshot(&source, self.region, self.cursor)?;
        RgbaImage::from_raw(frame.width, frame.height, frame.raw)
            .ok_or_else(|| error(tr!(capture_image_invalid_dimensions)))
    }

    #[cfg(any(windows, target_os = "macos"))]
    pub fn snapshot_hdr(self) -> Result<xcap::HdrCapture, CaptureError> {
        let (image, alpha) = self.snapshot_hdr_with_alpha()?;
        let mut result = xcap::HdrCapture::from_hdr(image);
        if let Some(alpha) = alpha {
            for ((rgba, bgra), a) in result
                .rgba
                .pixels_mut()
                .zip(result.bgra.chunks_exact_mut(4))
                .zip(alpha)
            {
                rgba[3] = a;
                bgra[3] = a;
            }
        }
        Ok(result)
    }

    /// Read the native linear scRGB image without allocating either SDR preview.
    #[cfg(any(windows, target_os = "macos"))]
    pub fn snapshot_hdr_image(self) -> Result<HdrImage, CaptureError> {
        self.snapshot_hdr_with_alpha().map(|(image, _)| image)
    }

    /// Check the target's own output color space without opening WGC.
    #[cfg(windows)]
    pub fn supports_hdr(&self) -> Result<bool, CaptureError> {
        platform::supports_hdr(*self)
    }

    /// None identifies a confirmed SDR source. Capture failures remain errors.
    #[cfg(windows)]
    pub fn snapshot_hdr_if_available(self) -> Result<Option<HdrSnapshot>, CaptureError> {
        platform::snapshot_hdr(self)
    }

    /// Straight scRGB and an optional 8-bit window alpha mask from one frame.
    #[cfg(any(windows, target_os = "macos"))]
    pub fn snapshot_hdr_with_alpha(self) -> Result<HdrSnapshot, CaptureError> {
        #[cfg(windows)]
        return self
            .snapshot_hdr_if_available()?
            .ok_or_else(platform::hdr_unavailable);
        #[cfg(target_os = "macos")]
        self.snapshot_display_hdr().map(|image| (image, None))
    }

    #[cfg(target_os = "macos")]
    fn snapshot_display_hdr(self) -> Result<HdrImage, CaptureError> {
        let (monitor, area, crop) = match self.resolve()? {
            Source::Screen(monitor) => {
                let area = Bounds::screen(&monitor)?;
                (monitor, area, area.crop(self.region)?)
            }
            Source::Desktop(bounds) => {
                let crop = bounds.crop(self.region)?;
                let monitor = Monitor::from_point(crop.x, crop.y).map_err(error)?;
                let area = Bounds::screen(&monitor)?;
                if crop.intersection(area) != Some(crop) {
                    return Err(error(tr!(hdr_selection_requires_single_display)));
                }
                (monitor, area, crop)
            }
            _ => return Err(error(tr!(hdr_capture_requires_display_source))),
        };
        platform::request_screen_access()?;
        let hdr = monitor.capture_image_hdr().map_err(|e| match e {
            xcap::XCapError::NotSupported => error(tr!(macos_hdr_capture_requirements)),
            other => error(other),
        })?;
        if area == crop {
            return Ok(hdr);
        }
        let [x, y, w, h] = crop.relative_to(area);
        let scale_x =
            |n: u32| (u64::from(n) * u64::from(hdr.width()) / u64::from(area.width)) as u32;
        let scale_y =
            |n: u32| (u64::from(n) * u64::from(hdr.height()) / u64::from(area.height)) as u32;
        hdr.crop(
            scale_x(x),
            scale_y(y),
            scale_x(x + w) - scale_x(x),
            scale_y(y + h) - scale_y(y),
        )
        .ok_or_else(|| error(tr!(invalid_hdr_selection)))
    }
}

pub fn capture_primary_rgba() -> Result<(FrameGeometry, Vec<u8>), CaptureError> {
    let image = Target::default().snapshot()?;
    Ok((
        FrameGeometry {
            width: image.width(),
            height: image.height(),
            format: PixelFormat::Rgba8,
        },
        image.into_raw(),
    ))
}

pub struct LiveSource {
    backend: platform::Stream,
    source: Source,
    region: Option<[u32; 4]>,
    pool: FrameBufferPool,
}

impl LiveSource {
    pub fn open(target: Target, fps: u32) -> Result<Self, CaptureError> {
        let source = target.resolve()?;
        let pool = FrameBufferPool::new(2);
        let backend = platform::Stream::open(&source, target.region, target.cursor, fps, &pool)?;
        Ok(Self {
            backend,
            source,
            region: target.region,
            pool,
        })
    }

    /// Re-query window position without repeating desktop enumeration.
    pub fn desktop_origin(&self) -> Result<(i32, i32), CaptureError> {
        let area = self.source.bounds()?.crop(self.region)?;
        Ok((area.x, area.y))
    }

    pub fn next(&self, timeout: Duration) -> Result<Option<Frame>, CaptureError> {
        self.backend
            .next(&self.source, self.region, timeout, &self.pool)
    }

    pub fn recycle(&self, bytes: Vec<u8>) {
        self.pool.recycle(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_desktop_crop_includes_local_offset() {
        let desktop = Bounds::desktop([-1600, -300, 1920, 1080]).unwrap();
        let area = desktop.crop(Some([1540, 250, 140, 100])).unwrap();
        assert_eq!((area.x, area.y), (-60, -50));
        let visible = area
            .intersection(Bounds::desktop([0, 0, 1920, 1080]).unwrap())
            .unwrap();
        assert_eq!(visible.relative_to(area), [60, 50, 80, 50]);
        assert!(area
            .intersection(Bounds::desktop([80, 0, 300, 300]).unwrap())
            .is_none());
    }

    #[test]
    fn reject_invalid_task_coordinates_before_allocation() {
        assert!(Bounds::desktop([i32::MAX, 0, 2, 1]).is_err());
        assert!(Bounds::desktop([0, 0, 16384, 16384]).is_err());
        let area = Bounds::desktop([0, 0, 1920, 1080]).unwrap();
        for invalid in [[0, 0, 0, 40], [1800, 0, 200, 40], [u32::MAX, 0, 10, 1]] {
            assert!(area.crop(Some(invalid)).is_err());
        }
    }
}
