use super::{listener::Output, InputError, InputEvent, InputEventKind};
use ritsukage_locale::tr;
use std::cell::{Cell, RefCell};
use std::sync::mpsc::Sender;
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::SystemInformation::GetTickCount64;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, HC_ACTION, KBDLLHOOKSTRUCT, MSG, MSLLHOOKSTRUCT, PM_REMOVE,
    WH_KEYBOARD_LL, WH_MOUSE_LL, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONDOWN, WM_MBUTTONDOWN,
    WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WM_QUIT, WM_RBUTTONDOWN, WM_SYSKEYDOWN, WM_SYSKEYUP,
};

// Windows dispatches low-level hooks on the thread that installed them.
// Independent recording jobs can therefore own independent, bounded queues.
thread_local! {
    static EVENT_SENDER: RefCell<Option<Output>> = const { RefCell::new(None) };
    static MODIFIERS: Cell<u32> = const { Cell::new(0) };
}

pub fn monotonic_timestamp_ns() -> u64 {
    unsafe { GetTickCount64() * 1_000_000 }
}

#[derive(Debug)]
pub(super) struct Stop(u32);

impl Stop {
    pub(super) fn stop(&self) {
        unsafe {
            let _ = PostThreadMessageW(self.0, WM_QUIT, 0, 0);
        }
    }
}

pub(super) fn worker(events: Output, ready: Sender<Result<Stop, InputError>>) {
    let (clicks, keys) = (events.wants_clicks(), events.wants_keys());
    EVENT_SENDER.set(Some(events));

    unsafe {
        let mut message = MSG::default();
        let _ = PeekMessageW(&mut message, std::ptr::null_mut(), 0, 0, PM_REMOVE);
        let keyboard = if keys {
            SetWindowsHookExW(WH_KEYBOARD_LL, Some(keyboard_proc), std::ptr::null_mut(), 0)
        } else {
            std::ptr::null_mut()
        };
        let mouse = if clicks {
            SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_proc), std::ptr::null_mut(), 0)
        } else {
            std::ptr::null_mut()
        };
        if (keys && keyboard.is_null()) || (clicks && mouse.is_null()) {
            if !keyboard.is_null() {
                let _ = UnhookWindowsHookEx(keyboard);
            }
            if !mouse.is_null() {
                let _ = UnhookWindowsHookEx(mouse);
            }
            let _ = ready.send(Err(InputError::Unavailable(
                tr!(windows_input_hook_failed).into(),
            )));
            return;
        }
        let _ = ready.send(Ok(Stop(GetCurrentThreadId())));
        while GetMessageW(&mut message, std::ptr::null_mut(), 0, 0) > 0 {}
        if keys {
            let _ = UnhookWindowsHookEx(keyboard);
        }
        if clicks {
            let _ = UnhookWindowsHookEx(mouse);
        }
    }
}

fn emit(event: InputEvent) {
    EVENT_SENDER.with_borrow(|sender| {
        if let Some(sender) = sender {
            sender.send(event);
        }
    });
}

unsafe extern "system" fn keyboard_proc(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if !EVENT_SENDER.with_borrow(|s| s.as_ref().is_some_and(Output::keys)) {
        MODIFIERS.set(0);
        return CallNextHookEx(std::ptr::null_mut(), code, message, data);
    }
    if code == HC_ACTION as i32 && data != 0 {
        let info = &*(data as *const KBDLLHOOKSTRUCT);
        let pressed = match message as u32 {
            WM_KEYDOWN | WM_SYSKEYDOWN => true,
            WM_KEYUP | WM_SYSKEYUP => false,
            _ => return CallNextHookEx(std::ptr::null_mut(), code, message, data),
        };
        let mask = super::keys::modifier(info.vkCode);
        if mask != 0 {
            let current = MODIFIERS.get();
            MODIFIERS.set(if pressed {
                current | mask
            } else {
                current & !mask
            });
        }
        if pressed {
            if let Some(key) = super::keys::shortcut(info.vkCode, MODIFIERS.get()) {
                emit(InputEvent {
                    kind: InputEventKind::KeyDown,
                    x: 0.0,
                    y: 0.0,
                    key_code: Some(key),
                    timestamp_ns: monotonic_timestamp_ns(),
                });
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, message, data)
}

unsafe extern "system" fn mouse_proc(code: i32, message: WPARAM, data: LPARAM) -> LRESULT {
    if !EVENT_SENDER.with_borrow(|s| s.as_ref().is_some_and(Output::clicks)) {
        return CallNextHookEx(std::ptr::null_mut(), code, message, data);
    }
    if code == HC_ACTION as i32 && data != 0 {
        let info = &*(data as *const MSLLHOOKSTRUCT);
        let positive = info.mouseData as i32 > 0;
        let button = match message as u32 {
            WM_LBUTTONDOWN => 1,
            WM_RBUTTONDOWN => 2,
            WM_MBUTTONDOWN => 4,
            WM_MOUSEWHEEL => {
                if positive {
                    8
                } else {
                    16
                }
            }
            WM_MOUSEHWHEEL => {
                if positive {
                    64
                } else {
                    32
                }
            }
            _ => return CallNextHookEx(std::ptr::null_mut(), code, message, data),
        };
        emit(InputEvent {
            kind: if button >= 8 {
                InputEventKind::MouseWheel
            } else {
                InputEventKind::MouseButtonDown
            },
            x: info.pt.x as f32,
            y: info.pt.y as f32,
            key_code: Some(button),
            timestamp_ns: monotonic_timestamp_ns(),
        });
    }
    CallNextHookEx(std::ptr::null_mut(), code, message, data)
}
