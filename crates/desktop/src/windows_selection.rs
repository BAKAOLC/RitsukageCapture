//! Keep display model and process name lookups out of the selection path.
use super::{
    error, platform::DpiScope, windows_actions::process_path, Bounds, CaptureError, Monitor,
    MonitorInfo, WindowInfo,
};
use ritsukage_locale::tr;
use std::{collections::HashMap, mem::size_of};
use windows::{
    core::BOOL,
    Win32::{
        Foundation::{HWND, LPARAM, RECT, TRUE},
        Graphics::{
            Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS},
            Gdi::{
                GetMonitorInfoW, MonitorFromRect, HMONITOR, MONITORINFOEXW, MONITOR_DEFAULTTONULL,
            },
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::{
                EnumWindows, GetForegroundWindow, GetShellWindow, GetWindowRect, GetWindowTextW,
                GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, IsZoomed,
                MONITORINFOF_PRIMARY,
            },
        },
    },
};

fn monitor_info(id: u32) -> Result<MONITORINFOEXW, CaptureError> {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    unsafe {
        GetMonitorInfoW(HMONITOR(id as usize as _), (&raw mut info).cast())
            .ok()
            .map_err(error)?;
    }
    Ok(info)
}

fn bounds(r: RECT) -> Result<Bounds, CaptureError> {
    Bounds::new(
        r.left,
        r.top,
        (r.right - r.left) as u32,
        (r.bottom - r.top) as u32,
    )
}

pub(super) fn screen_bounds(monitor: &Monitor) -> Result<Bounds, CaptureError> {
    let _dpi = DpiScope::enter();
    bounds(
        monitor_info(monitor.id().map_err(error)?)?
            .monitorInfo
            .rcMonitor,
    )
}

pub(super) fn intersects_display(area: Bounds) -> bool {
    let _dpi = DpiScope::enter();
    let rect = RECT {
        left: area.x,
        top: area.y,
        right: area.x + area.width as i32,
        bottom: area.y + area.height as i32,
    };
    !unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONULL) }.is_invalid()
}

/// Physical display rectangles and effective DPI for the selection overlay.
/// Use `monitor_details` for model names, refresh rates and rotation.
pub fn selection_monitors() -> Result<Vec<MonitorInfo>, CaptureError> {
    let _dpi = DpiScope::enter();
    Monitor::all()
        .map_err(error)?
        .into_iter()
        .map(|monitor| {
            let id = monitor.id().map_err(error)?;
            let info = monitor_info(id)?;
            let area = bounds(info.monitorInfo.rcMonitor)?;
            let name = String::from_utf16_lossy(info.szDevice.split(|&c| c == 0).next().unwrap());
            let (mut x, mut y) = (96, 96);
            let scale_factor = unsafe {
                GetDpiForMonitor(
                    HMONITOR(id as usize as _),
                    MDT_EFFECTIVE_DPI,
                    &mut x,
                    &mut y,
                )
            }
            .map_or(1., |_| x as f32 / 96.);
            Ok(MonitorInfo {
                id,
                friendly_name: name.clone(),
                name,
                x: area.x,
                y: area.y,
                width: area.width,
                height: area.height,
                scale_factor,
                rotation_degrees: 0.,
                refresh_hz: 0.,
                primary: info.monitorInfo.dwFlags & MONITORINFOF_PRIMARY != 0,
            })
        })
        .collect()
}

pub(super) fn cloaked(hwnd: HWND) -> bool {
    let mut state = 0u32;
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&raw mut state).cast(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && state != 0
    }
}

fn window_frame(hwnd: HWND) -> Result<Bounds, CaptureError> {
    let mut rect = RECT::default();
    unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&raw mut rect).cast(),
            size_of::<RECT>() as u32,
        )
        .or_else(|_| GetWindowRect(hwnd, &mut rect))
        .map_err(error)?;
    }
    bounds(rect)
}

pub(super) fn window_bounds(id: u32) -> Result<Bounds, CaptureError> {
    let _dpi = DpiScope::enter();
    let hwnd = HWND(id as usize as _);
    if !unsafe { IsWindowVisible(hwnd) }.as_bool() || cloaked(hwnd) {
        if !unsafe { IsWindow(Some(hwnd)) }.as_bool() {
            return Err(CaptureError::SourceClosed);
        }
        return Err(error(tr!(capture_window_closed_or_hidden)));
    }
    if unsafe { IsIconic(hwnd) }.as_bool() {
        return Err(error(tr!(capture_window_minimized)));
    }
    window_frame(hwnd)
}

struct Candidates {
    windows: Vec<WindowInfo>,
    shell: HWND,
    foreground: HWND,
    include_minimized: bool,
}

unsafe extern "system" fn collect(hwnd: HWND, data: LPARAM) -> BOOL {
    // EnumWindows calls us synchronously in z-order with an exclusive borrow.
    let list = unsafe { &mut *(data.0 as *mut Candidates) };
    let mut pid = 0;
    let mut title = [0u16; 1024];
    let (minimized, len) = unsafe {
        if hwnd == list.shell
            || !IsWindowVisible(hwnd).as_bool()
            || GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0
            || pid == std::process::id()
        {
            return TRUE;
        }
        let minimized = IsIconic(hwnd).as_bool();
        if minimized && !list.include_minimized {
            return TRUE;
        }
        // For other processes GetWindowTextW reads the stored caption without
        // sending WM_GETTEXT to an application that may be unresponsive.
        (minimized, GetWindowTextW(hwnd, &mut title))
    };
    if len == 0 || cloaked(hwnd) {
        return TRUE;
    }
    if let Ok(area) = window_frame(hwnd) {
        list.windows.push(WindowInfo {
            id: hwnd.0 as u32,
            pid,
            app_name: String::new(),
            title: String::from_utf16_lossy(&title[..len as usize]),
            x: area.x,
            y: area.y,
            width: area.width,
            height: area.height,
            minimized,
            maximized: unsafe { IsZoomed(hwnd) }.as_bool(),
            focused: hwnd == list.foreground,
        });
    }
    TRUE
}

pub(super) fn enumerate(include_minimized: bool) -> Result<Vec<WindowInfo>, CaptureError> {
    let _dpi = DpiScope::enter();
    let mut list = Candidates {
        windows: Vec::new(),
        shell: unsafe { GetShellWindow() },
        foreground: unsafe { GetForegroundWindow() },
        include_minimized,
    };
    unsafe {
        EnumWindows(Some(collect), LPARAM((&raw mut list) as isize)).map_err(error)?;
    }
    Ok(list.windows)
}

/// Visible external windows in front-to-back order. The selection tool only
/// needs captions and geometry, so application names are left empty.
pub fn selection_windows() -> Result<Vec<WindowInfo>, CaptureError> {
    enumerate(false)
}

/// Resolve executable stems like Process.ProcessName in the original recorder.
/// Multiple windows can share a process. Keep the cache local to this snapshot.
pub fn window_details() -> Result<Vec<WindowInfo>, CaptureError> {
    let mut windows = enumerate(true)?;
    let mut names = HashMap::new();
    let mut path = vec![0; 32768];
    for window in &mut windows {
        window.app_name = names
            .entry(window.pid)
            .or_insert_with(|| {
                process_path(window.pid, &mut path)
                    .and_then(|p| {
                        p.file_stem()
                            .map(|stem| stem.to_string_lossy().into_owned())
                    })
                    .unwrap_or_default()
            })
            .clone();
    }
    Ok(windows)
}
