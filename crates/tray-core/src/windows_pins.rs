use super::TrayError;
use ritsukage_locale::tr;
use std::ffi::c_void;
use windows_sys::Win32::Foundation::{HINSTANCE, HWND};
use windows_sys::Win32::Graphics::Gdi::{
    GetDC, ReleaseDC, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, SRCCOPY,
};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, SetWindowPos, ShowWindow,
    HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SW_HIDE, SW_SHOW,
    WNDCLASSW, WS_EX_LAYERED, WS_EX_TOOLWINDOW, WS_POPUP,
};

const CLASS_NAME: &[u16] = &[82, 105, 116, 115, 117, 107, 97, 103, 101, 80, 105, 110, 0];

pub struct WindowsPinnedWindow {
    hwnd: HWND,
    width: i32,
    height: i32,
}

impl std::fmt::Debug for WindowsPinnedWindow {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsPinnedWindow")
            .field("hwnd", &self.hwnd)
            .field("width", &self.width)
            .field("height", &self.height)
            .finish()
    }
}

impl WindowsPinnedWindow {
    pub fn create(width: u32, height: u32, pixels: &[u8]) -> Result<Self, TrayError> {
        if width == 0 || height == 0 || pixels.len() != width as usize * height as usize * 4 {
            return Err(TrayError::Unavailable(
                tr!(pinned_image_invalid_pixels).into(),
            ));
        }
        unsafe {
            let instance: HINSTANCE = GetModuleHandleW(std::ptr::null());
            let class = WNDCLASSW {
                lpfnWndProc: Some(DefWindowProcW),
                hInstance: instance,
                lpszClassName: CLASS_NAME.as_ptr(),
                ..Default::default()
            };
            let _ = RegisterClassW(&class);
            let hwnd = CreateWindowExW(
                WS_EX_TOOLWINDOW | WS_EX_LAYERED,
                CLASS_NAME.as_ptr(),
                CLASS_NAME.as_ptr(),
                WS_POPUP,
                80,
                80,
                width as i32,
                height as i32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                instance,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return Err(TrayError::Unavailable(
                    tr!(pinned_image_window_creation_failed).into(),
                ));
            }
            let window = Self {
                hwnd,
                width: width as i32,
                height: height as i32,
            };
            window.set_topmost(true);
            window.update(pixels)?;
            window.set_visible(true);
            Ok(window)
        }
    }

    pub fn update(&self, pixels: &[u8]) -> Result<(), TrayError> {
        if pixels.len() != (self.width * self.height * 4) as usize {
            return Err(TrayError::Unavailable(
                tr!(pinned_image_update_pixel_count_mismatch).into(),
            ));
        }
        let mut bgra = pixels.to_vec();
        for pixel in bgra.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        unsafe {
            let dc = GetDC(self.hwnd);
            if dc.is_null() {
                return Err(TrayError::Unavailable(
                    tr!(pinned_image_drawing_context_unavailable).into(),
                ));
            }
            let mut bitmap = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: self.width,
                    biHeight: -self.height,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    ..Default::default()
                },
                ..Default::default()
            };
            let result = StretchDIBits(
                dc,
                0,
                0,
                self.width,
                self.height,
                0,
                0,
                self.width,
                self.height,
                bgra.as_ptr() as *const c_void,
                &mut bitmap,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            ReleaseDC(self.hwnd, dc);
            if result == 0 {
                return Err(TrayError::Unavailable(tr!(pinned_image_draw_failed).into()));
            }
        }
        Ok(())
    }

    pub fn set_visible(&self, visible: bool) {
        unsafe {
            ShowWindow(self.hwnd, if visible { SW_SHOW } else { SW_HIDE });
        }
    }

    pub fn set_topmost(&self, topmost: bool) {
        unsafe {
            SetWindowPos(
                self.hwnd,
                if topmost {
                    HWND_TOPMOST
                } else {
                    HWND_NOTOPMOST
                },
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        }
    }
}

impl Drop for WindowsPinnedWindow {
    fn drop(&mut self) {
        unsafe {
            DestroyWindow(self.hwnd);
        }
    }
}
