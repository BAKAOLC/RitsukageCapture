use super::{TrayAction, TrayAppearance, TrayClickSequencer, TrayError, TrayMenu, TrayService};
use std::cell::RefCell;
use std::sync::Mutex;
#[path = "windows_menu.rs"]
mod popup;
use std::cell::{Cell, OnceCell};
use std::ptr::{null, null_mut};
use std::sync::{mpsc, Arc};
use std::thread::{self, JoinHandle};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_MODIFY, NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, KillTimer,
    LoadIconW, PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SendMessageW,
    SetTimer, IDI_APPLICATION, MSG, WM_APP, WM_CANCELMODE, WM_CLOSE, WM_CONTEXTMENU, WM_DESTROY,
    WM_DRAWITEM, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_MBUTTONUP, WM_MEASUREITEM, WM_RBUTTONUP,
    WM_TIMER, WNDCLASSW,
};
const CALLBACK_MESSAGE: u32 = WM_APP + 0x42;
const INSTALL: u32 = WM_APP + 0x43;
const APPEARANCE: u32 = WM_APP + 0x44;
const ICON_ID: u32 = 0x5243;
type Callback = Arc<dyn Fn(TrayAction) + Send + Sync>;

struct TrayState {
    callback: Callback,
    installed: Cell<bool>,
    clicks: RefCell<TrayClickSequencer>,
    menu: Arc<Mutex<TrayMenu>>,
    taskbar_created: u32,
}
thread_local! {
    static STATE: OnceCell<TrayState> = const { OnceCell::new() };
}

pub struct WindowsTray {
    hwnd: usize,
    menu: Arc<Mutex<TrayMenu>>,
    callback: Callback,
    thread: Option<JoinHandle<()>>,
}

impl std::fmt::Debug for WindowsTray {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsTray").finish_non_exhaustive()
    }
}

impl WindowsTray {
    pub fn new<F>(callback: F) -> Result<Self, TrayError>
    where
        F: Fn(TrayAction) + Send + Sync + 'static,
    {
        let (tx, rx) = mpsc::sync_channel(1);
        let callback: Callback = Arc::new(callback);
        let worker_callback = callback.clone();
        let menu = Arc::new(Mutex::new(TrayMenu::default()));
        let worker_menu = menu.clone();
        let thread = thread::Builder::new()
            .name("RitsukageCapture tray".into())
            .spawn(move || worker(tx, worker_callback, worker_menu))
            .map_err(|e| TrayError::Unavailable(e.to_string()))?;
        let hwnd = rx.recv().map_err(|_| TrayError::WindowCreation)?;
        Ok(Self {
            hwnd,
            menu,
            callback,
            thread: Some(thread),
        })
    }
}

impl TrayService for WindowsTray {
    fn install(&mut self) -> Result<(), TrayError> {
        if unsafe { SendMessageW(self.hwnd as HWND, INSTALL, 0, 0) } == 0 {
            return Err(TrayError::IconUnavailable);
        }
        Ok(())
    }
    fn update_menu(&mut self, menu: TrayMenu) -> Result<(), TrayError> {
        let mut current = self.menu.lock().unwrap();
        if current.appearance != menu.appearance {
            unsafe {
                PostMessageW(self.hwnd as HWND, APPEARANCE, 0, 0);
            }
        }
        *current = menu;
        Ok(())
    }
    fn dispatch(&self, action: TrayAction) -> Result<(), TrayError> {
        (self.callback)(action);
        Ok(())
    }
}

impl Drop for WindowsTray {
    fn drop(&mut self) {
        unsafe {
            PostMessageW(self.hwnd as HWND, WM_CANCELMODE, 0, 0);
            PostMessageW(self.hwnd as HWND, WM_CLOSE, 0, 0);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn worker(tx: mpsc::SyncSender<usize>, callback: Callback, menu: Arc<Mutex<TrayMenu>>) {
    unsafe {
        let instance = GetModuleHandleW(null());
        let class = WNDCLASSW {
            lpfnWndProc: Some(tray_proc),
            hInstance: instance,
            lpszClassName: windows_sys::w!("RitsukageCapture.Tray"),
            ..Default::default()
        };
        RegisterClassW(&class);
        let hwnd = CreateWindowExW(
            0,
            class.lpszClassName,
            null(),
            0,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        if hwnd.is_null() {
            return;
        }
        STATE.with(|state| {
            let _ = state.set(TrayState {
                callback,
                menu,
                clicks: Default::default(),
                installed: Cell::new(false),
                taskbar_created: RegisterWindowMessageW(windows_sys::w!("TaskbarCreated")),
            });
        });
        if tx.send(hwnd as usize).is_err() {
            DestroyWindow(hwnd);
            return;
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            DispatchMessageW(&message);
        }
    }
}

unsafe extern "system" fn tray_proc(
    hwnd: HWND,
    message: u32,
    w_param: WPARAM,
    l_param: LPARAM,
) -> LRESULT {
    STATE.with(|slot| {
        let Some(state) = slot.get() else {
            return DefWindowProcW(hwnd, message, w_param, l_param);
        };
        match message {
            INSTALL => {
                if !state.installed.get() {
                    state.installed.set(install_icon(
                        hwnd,
                        state.menu.lock().unwrap().appearance,
                        false,
                    ));
                }
                state.installed.get() as LRESULT
            }
            msg if msg == APPEARANCE || (msg != 0 && msg == state.taskbar_created) => {
                let mode = state.menu.lock().unwrap().appearance;
                if mode == TrayAppearance::Hidden {
                    if state.installed.replace(false) {
                        Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                    }
                } else {
                    // At sign-in Explorer may create the notification area after we start.
                    let replace = msg == APPEARANCE && state.installed.get();
                    let available = install_icon(hwnd, mode, replace);
                    state.installed.set(available);
                    (state.callback)(TrayAction::IconAvailable(available));
                }
                0
            }
            CALLBACK_MESSAGE if w_param == ICON_ID as usize => {
                let action = match l_param as u32 {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK | WM_MBUTTONUP => {
                        let [single, double, middle] = state.menu.lock().unwrap().gestures;
                        let mut clicks = state.clicks.borrow_mut();
                        let action =
                            clicks.process_windows_message(l_param as u32, single, double, middle);
                        match l_param as u32 {
                            WM_LBUTTONUP if clicks.pending_single.is_some() => {
                                SetTimer(hwnd, 1, GetDoubleClickTime(), None);
                            }
                            WM_LBUTTONDBLCLK => {
                                KillTimer(hwnd, 1);
                            }
                            _ => {}
                        }
                        action
                    }
                    WM_RBUTTONUP | WM_CONTEXTMENU => {
                        let snapshot = state.menu.lock().unwrap().clone();
                        popup::show(hwnd, snapshot)
                    }
                    _ => None,
                };
                if let Some(action) = action {
                    (state.callback)(action);
                }
                0
            }
            WM_TIMER if w_param == 1 => {
                KillTimer(hwnd, 1);
                if let Some(action) = state.clicks.borrow_mut().take_pending_single() {
                    (state.callback)(action);
                }
                0
            }
            WM_MEASUREITEM | WM_DRAWITEM if w_param == 0 => popup::paint(message, l_param),
            WM_DESTROY => {
                if state.installed.replace(false) {
                    Shell_NotifyIconW(NIM_DELETE, &icon_data(hwnd));
                }
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, message, w_param, l_param),
        }
    })
}

fn icon_data(hwnd: HWND) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: ICON_ID,
        ..Default::default()
    }
}

unsafe fn custom_icon(mode: TrayAppearance) -> windows_sys::Win32::UI::WindowsAndMessaging::HICON {
    use windows_sys::Win32::{
        Graphics::Gdi::{CreateBitmap, DeleteObject},
        UI::WindowsAndMessaging::{CreateIconIndirect, ICONINFO},
    };
    let Ok(mut image) = mode.image() else {
        return null_mut();
    };
    let (w, h) = image.dimensions();
    for pixel in image.pixels_mut() {
        let [r, g, b, a] = pixel.0;
        let scale = |c: u8| (u16::from(c) * u16::from(a) / 255) as u8;
        pixel.0 = [scale(b), scale(g), scale(r), a];
    }
    let color = CreateBitmap(w as i32, h as i32, 1, 32, image.as_ptr().cast());
    let mask = CreateBitmap(w as i32, h as i32, 1, 1, [0u8; 128].as_ptr().cast());
    let icon = CreateIconIndirect(&ICONINFO {
        fIcon: 1,
        hbmColor: color,
        hbmMask: mask,
        ..Default::default()
    });
    DeleteObject(mask);
    DeleteObject(color);
    icon
}
unsafe fn install_icon(hwnd: HWND, mode: TrayAppearance, replace: bool) -> bool {
    let custom = if matches!(mode, TrayAppearance::Monochrome(_)) {
        custom_icon(mode)
    } else {
        null_mut()
    };
    let mut icon = if custom.is_null() {
        LoadIconW(GetModuleHandleW(null()), 1usize as *const u16)
    } else {
        custom
    };
    if icon.is_null() {
        icon = LoadIconW(null_mut(), IDI_APPLICATION);
    }
    let mut data = NOTIFYICONDATAW {
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
        uCallbackMessage: CALLBACK_MESSAGE,
        hIcon: icon,
        ..icon_data(hwnd)
    };
    for (dest, ch) in data.szTip.iter_mut().zip("RitsukageCapture".encode_utf16()) {
        *dest = ch;
    }
    let installed = (replace && Shell_NotifyIconW(NIM_MODIFY, &data) != 0)
        || Shell_NotifyIconW(NIM_ADD, &data) != 0;
    if !custom.is_null() {
        windows_sys::Win32::UI::WindowsAndMessaging::DestroyIcon(custom);
    }
    installed
}
