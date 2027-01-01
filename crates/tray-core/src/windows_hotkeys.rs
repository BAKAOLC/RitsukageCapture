use super::{ShortcutAction, ShortcutGesture, ShortcutService, TrayError};
use ritsukage_locale::tr;
use std::ptr::null_mut;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread::{self, JoinHandle};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetMessageW, PeekMessageW, PostThreadMessageW, MSG, PM_NOREMOVE, WM_APP, WM_HOTKEY,
};

const COMMAND: u32 = WM_APP + 1;
enum Command {
    Register {
        action: ShortcutAction,
        gesture: ShortcutGesture,
        reply: Sender<Result<(), TrayError>>,
    },
    Clear {
        reply: Sender<()>,
    },
    Stop,
}

pub struct WindowsGlobalHotkeys {
    tx: Sender<Command>,
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}
impl std::fmt::Debug for WindowsGlobalHotkeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("WindowsGlobalHotkeys")
            .finish_non_exhaustive()
    }
}
impl WindowsGlobalHotkeys {
    pub fn new<F>(callback: F) -> Result<Self, TrayError>
    where
        F: Fn(ShortcutAction) + Send + Sync + 'static,
    {
        let (tx, rx) = mpsc::channel();
        let (ready, started) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("RitsukageCapture global hotkeys".into())
            .spawn(move || worker(rx, ready, callback))
            .map_err(|e| TrayError::ShortcutRegistration(e.to_string()))?;
        Ok(Self {
            tx,
            thread_id: started.recv().map_err(|_| {
                TrayError::ShortcutRegistration(tr!(shortcut_listener_start_failed).into())
            })?,
            thread: Some(thread),
        })
    }
    fn send(&self, command: Command) -> Result<(), TrayError> {
        self.tx
            .send(command)
            .map_err(|_| TrayError::ShortcutRegistration(tr!(shortcut_listener_stopped).into()))?;
        if unsafe { PostThreadMessageW(self.thread_id, COMMAND, 0, 0) } == 0 {
            return Err(TrayError::ShortcutRegistration(
                std::io::Error::last_os_error().to_string(),
            ));
        }
        Ok(())
    }
}
impl ShortcutService for WindowsGlobalHotkeys {
    fn register(&mut self, action: ShortcutAction, gesture: &str) -> Result<(), TrayError> {
        let gesture = ShortcutGesture::parse(gesture)?;
        let (reply_tx, reply_rx) = mpsc::channel();
        self.send(Command::Register {
            action,
            gesture,
            reply: reply_tx,
        })?;
        reply_rx
            .recv()
            .map_err(|_| TrayError::ShortcutRegistration(tr!(shortcut_listener_stopped).into()))?
    }
    fn unregister_all(&mut self) {
        let (reply_tx, reply_rx) = mpsc::channel();
        if self.send(Command::Clear { reply: reply_tx }).is_ok() {
            let _ = reply_rx.recv();
        }
    }
}
impl Drop for WindowsGlobalHotkeys {
    fn drop(&mut self) {
        if self.send(Command::Stop).is_err() {
            return;
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn worker(rx: Receiver<Command>, ready: mpsc::SyncSender<u32>, callback: impl Fn(ShortcutAction)) {
    let mut bindings = std::collections::HashMap::<i32, ShortcutAction>::new();
    let mut next_id = 1_i32;
    unsafe {
        let mut message = MSG::default();
        PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
        if ready.send(GetCurrentThreadId()).is_err() {
            return;
        }
        while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
            if message.message == WM_HOTKEY {
                if let Some(action) = bindings.get(&(message.wParam as i32)).copied() {
                    callback(action);
                }
                continue;
            }
            while let Ok(command) = rx.try_recv() {
                match command {
                    Command::Register {
                        action,
                        gesture,
                        reply,
                    } => {
                        let id = next_id;
                        let modifiers = gesture.modifiers | MOD_NOREPEAT;
                        let ok = RegisterHotKey(null_mut(), id, modifiers, gesture.key) != 0;
                        if ok {
                            bindings.insert(id, action);
                            next_id = next_id.saturating_add(1);
                            let _ = reply.send(Ok(()));
                        } else {
                            let _ = reply.send(Err(TrayError::ShortcutRegistration(tr!(
                                windows_hotkey_registration_failed,
                                gesture
                            ))));
                        }
                    }
                    Command::Clear { reply } => {
                        for id in bindings.keys() {
                            UnregisterHotKey(null_mut(), *id);
                        }
                        bindings.clear();
                        next_id = 1;
                        let _ = reply.send(());
                    }
                    Command::Stop => {
                        for id in bindings.keys() {
                            UnregisterHotKey(null_mut(), *id);
                        }
                        return;
                    }
                }
            }
        }
    }
}

/// Ignore the desktop, our own overlays, and ordinary maximized windows.
pub fn foreground_is_fullscreen() -> bool {
    use windows_sys::Win32::{
        Foundation::RECT,
        Graphics::Gdi::{
            GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
        },
        UI::{
            Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN},
            WindowsAndMessaging::{
                GetDesktopWindow, GetForegroundWindow, GetShellWindow, GetWindowLongW,
                GetWindowRect, GetWindowThreadProcessId, IsZoomed, GWL_STYLE, WS_CAPTION,
                WS_THICKFRAME,
            },
        },
    };
    unsafe {
        let window = GetForegroundWindow();
        if window.is_null() || window == GetShellWindow() || window == GetDesktopWindow() {
            return false;
        }
        let mut process = 0;
        GetWindowThreadProcessId(window, &mut process);
        if process == std::process::id() {
            return false;
        }
        let mut state = 0;
        if SHQueryUserNotificationState(&mut state) >= 0 && state == QUNS_RUNNING_D3D_FULL_SCREEN {
            return true;
        }
        if IsZoomed(window) != 0
            || GetWindowLongW(window, GWL_STYLE) as u32 & (WS_CAPTION | WS_THICKFRAME) != 0
        {
            return false;
        }
        let mut bounds = RECT::default();
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetWindowRect(window, &mut bounds) == 0
            || GetMonitorInfoW(
                MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST),
                &mut info,
            ) == 0
        {
            return false;
        }
        let display = info.rcMonitor;
        bounds.left == display.left
            && bounds.right == display.right
            && bounds.top == display.top
            && bounds.bottom == display.bottom
    }
}
