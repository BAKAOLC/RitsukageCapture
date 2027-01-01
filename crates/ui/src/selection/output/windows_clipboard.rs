use super::*;
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::{
    Foundation::GlobalFree,
    System::{DataExchange::*, Memory::*},
    UI::{Input::KeyboardAndMouse::*, Shell::DROPFILES, WindowsAndMessaging::*},
};

pub fn append_files(paths: &[&Path]) -> Result<(), String> {
    let wide = paths
        .iter()
        .flat_map(|path| path.as_os_str().encode_wide().chain([0]))
        .chain([0])
        .collect::<Vec<_>>();
    let offset = std::mem::size_of::<DROPFILES>();
    let len = offset + wide.len() * 2;
    set_format(15, len, |block| unsafe {
        block.cast::<DROPFILES>().write(DROPFILES {
            pFiles: offset as u32,
            fWide: 1,
            ..Default::default()
        });
        std::ptr::copy_nonoverlapping(wide.as_ptr(), block.add(offset).cast::<u16>(), wide.len());
    })
}

pub fn append_png(png: &[u8]) -> Result<(), String> {
    for name in [windows_sys::w!("PNG"), windows_sys::w!("image/png")] {
        let format = unsafe { RegisterClipboardFormatW(name) };
        if format == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        set_format(format, png.len(), |block| unsafe {
            std::ptr::copy_nonoverlapping(png.as_ptr(), block, png.len());
        })?;
    }
    Ok(())
}

fn set_format(format: u32, len: usize, fill: impl FnOnce(*mut u8)) -> Result<(), String> {
    // Keep DIBV5 or text already published by arboard, and append an
    // additional format only while the clipboard sequence remains unchanged.
    unsafe {
        let sequence = GetClipboardSequenceNumber();
        if OpenClipboard(std::ptr::null_mut()) == 0 {
            return Err(std::io::Error::last_os_error().to_string());
        }
        let append = || {
            if sequence != GetClipboardSequenceNumber() {
                return Err(tr!(clipboard_changed).into());
            }
            let handle = GlobalAlloc(GMEM_MOVEABLE, len);
            if handle.is_null() {
                return Err(std::io::Error::last_os_error().to_string());
            }
            let block = GlobalLock(handle).cast::<u8>();
            if !block.is_null() {
                fill(block);
                GlobalUnlock(handle);
                if !SetClipboardData(format, handle).is_null() {
                    return Ok(());
                }
            }
            let error = std::io::Error::last_os_error();
            GlobalFree(handle);
            Err(error.to_string())
        };
        let result = append();
        CloseClipboard();
        result
    }
}

#[derive(Clone, Copy, PartialEq)]
struct FocusWindow {
    window: usize,
    child: usize,
    thread: u32,
    process: u32,
}

fn focus_window() -> Option<FocusWindow> {
    unsafe {
        let window = GetForegroundWindow();
        let mut process = 0;
        let thread = GetWindowThreadProcessId(window, &mut process);
        if thread == 0 || process == std::process::id() {
            return None;
        }
        let mut info = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(thread, &mut info) == 0
            || info.hwndActive != window
            || info.hwndFocus.is_null()
        {
            return None;
        }
        Some(FocusWindow {
            window: window as usize,
            child: info.hwndFocus as usize,
            thread,
            process,
        })
    }
}

#[derive(Clone)]
pub struct Focus {
    window: FocusWindow,
    input: Vec<i32>,
}

// Several text fields can share the same HWND (notably in browsers).
// Compare the accessibility runtime ID as well as the native focus window.
fn input_identity(pid: u32) -> Option<Vec<i32>> {
    use windows::Win32::{
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER,
                COINIT_MULTITHREADED,
            },
            Ole::{SafeArrayDestroy, SafeArrayGetElement, SafeArrayGetLBound, SafeArrayGetUBound},
        },
        UI::Accessibility::{CUIAutomation, IUIAutomation},
    };
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let id = (|| {
            let automation: IUIAutomation =
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()?;
            let focused = automation.GetFocusedElement().ok()?;
            if focused.CurrentProcessId().ok()? as u32 != pid {
                return None;
            }
            let data = focused.GetRuntimeId().ok()?;
            if data.is_null() {
                return None;
            }
            let value = (|| {
                let first = SafeArrayGetLBound(data, 1).ok()?;
                let last = SafeArrayGetUBound(data, 1).ok()?;
                if last < first {
                    return None;
                }
                (first..=last)
                    .map(|index| {
                        let mut element = 0_i32;
                        SafeArrayGetElement(data, &index, std::ptr::from_mut(&mut element).cast())
                            .ok()?;
                        Some(element)
                    })
                    .collect::<Option<Vec<_>>>()
            })();
            let _ = SafeArrayDestroy(data);
            value
        })();
        CoUninitialize();
        id
    }
}

pub fn focus() -> Option<Focus> {
    let window = focus_window()?;
    let (tx, rx) = std::sync::mpsc::sync_channel(1);
    std::thread::spawn(move || {
        let _ = tx.send(input_identity(window.process));
    });
    let input = rx.recv_timeout(Duration::from_millis(180)).ok()??;
    (focus_window() == Some(window)).then_some(Focus { window, input })
}

fn modifiers_down() -> bool {
    [VK_SHIFT, VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN]
        .iter()
        .any(|key| unsafe { GetAsyncKeyState(i32::from(*key)) } < 0)
}

pub fn paste(ctx: &Context) {
    let target = ctx
        .data_mut(|d| d.remove_temp::<Option<Focus>>(egui::Id::unique("screenshot-paste-focus")))
        .flatten();
    let Some(target) = target else { return };
    let sequence = unsafe { GetClipboardSequenceNumber() };
    if sequence == 0 {
        return;
    }
    std::thread::spawn(move || {
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(15));
            if unsafe { GetClipboardSequenceNumber() } != sequence {
                return;
            }
            match focus_window() {
                None => continue,
                Some(active) if active != target.window => return,
                _ => {}
            }
            if modifiers_down() {
                continue;
            }
            if input_identity(target.window.process).as_ref() != Some(&target.input)
                || focus_window() != Some(target.window)
                || modifiers_down()
                || unsafe { GetClipboardSequenceNumber() } != sequence
            {
                return;
            }
            let key = |code, flags| INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: code,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            };
            let events = [
                key(VK_CONTROL, 0),
                key(VK_V, 0),
                key(VK_V, KEYEVENTF_KEYUP),
                key(VK_CONTROL, KEYEVENTF_KEYUP),
            ];
            let size = std::mem::size_of::<INPUT>() as i32;
            unsafe {
                let sent = SendInput(events.len() as u32, events.as_ptr(), size);
                if (1..4).contains(&sent) {
                    let releases = if sent == 2 {
                        &events[2..]
                    } else {
                        &events[3..]
                    };
                    SendInput(releases.len() as u32, releases.as_ptr(), size);
                }
            }
            break;
        }
    });
}
