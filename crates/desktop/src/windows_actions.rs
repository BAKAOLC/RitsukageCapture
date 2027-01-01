use ritsukage_locale::tr;
use std::{ffi::OsString, os::windows::ffi::OsStringExt, path::PathBuf};
mod file_views;
use windows::{
    core::{Interface, PWSTR},
    Win32::{
        Foundation::{CloseHandle, HWND, POINT},
        System::{
            Com::{
                CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IDispatch,
                IServiceProvider, CLSCTX_ALL, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED,
            },
            Threading::{
                OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
                PROCESS_QUERY_LIMITED_INFORMATION,
            },
            Variant::VARIANT,
        },
        UI::{
            Shell::{
                IFolderView2, IShellBrowser, IShellWindows, IWebBrowserApp, SID_STopLevelBrowser,
                ShellWindows, SIGDN_FILESYSPATH, SWC_DESKTOP, SWFO_NEEDDISPATCH,
            },
            WindowsAndMessaging::*,
        },
    },
};

fn window_class(window: HWND) -> String {
    let mut buffer = [0; 128];
    let len = unsafe { GetClassNameW(window, &mut buffer) };
    String::from_utf16_lossy(&buffer[..len as usize])
}

/// Start a copy-only shell drag on the preview window's UI thread.
pub fn drag_file(path: &std::path::Path) -> Result<(), String> {
    use windows::{
        core::HSTRING,
        Win32::{
            System::{
                Com::IDataObject,
                Ole::{OleInitialize, OleUninitialize, DROPEFFECT_COPY},
            },
            UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop},
        },
    };
    let path = std::path::absolute(path).map_err(|error| error.to_string())?;
    let name = HSTRING::from(path.as_os_str());
    // Release all shell objects before balancing this call to OleInitialize.
    unsafe {
        OleInitialize(None).map_err(|error| error.to_string())?;
        let result = (|| {
            let item: IShellItem = SHCreateItemFromParsingName(&name, None)?;
            let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
            SHDoDragDrop(Some(GetForegroundWindow()), &data, None, DROPEFFECT_COPY)
        })();
        OleUninitialize();
        result.map(|_| ()).map_err(|error| error.to_string())
    }
}

/// Toggle the root window, leaving focus and window geometry untouched.
pub fn toggle_topmost_at_pointer() -> Result<bool, String> {
    let _dpi = super::platform::DpiScope::enter();
    let (x, y) = super::cursor_position().map_err(|e| e.to_string())?;
    unsafe {
        let target = GetAncestor(WindowFromPoint(POINT { x, y }), GA_ROOT);
        if target.0.is_null()
            || matches!(
                window_class(target).as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            )
        {
            return Err(tr!(always_on_top_no_window_under_pointer).into());
        }
        let topmost = || GetWindowLongW(target, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
        let enabled = !topmost();
        let order = if enabled {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        SetWindowPos(
            target,
            Some(order),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        )
        .map_err(|e| tr!(always_on_top_toggle_failed, e))?;
        if topmost() != enabled {
            return Err(tr!(always_on_top_not_applied).into());
        }
        Ok(enabled)
    }
}

/// Return only filesystem items in the active, visible Explorer tab.
fn shell_view(
    dispatch: &IDispatch,
    owner: Option<HWND>,
) -> windows::core::Result<Option<Vec<PathBuf>>> {
    unsafe {
        let services: IServiceProvider = dispatch.cast()?;
        let browser: IShellBrowser = services.QueryService(&SID_STopLevelBrowser)?;
        let view = browser.QueryActiveShellView()?;
        let window = view.GetWindow()?;
        if !IsWindowVisible(window).as_bool()
            || owner.is_some_and(|root| GetAncestor(window, GA_ROOTOWNER) != root)
        {
            return Ok(None);
        }
        let folder: IFolderView2 = view.cast()?;
        let selected = folder.GetSelection(false)?;
        let mut files = Vec::new();
        for index in 0..selected.GetCount()? {
            let item = selected.GetItemAt(index)?;
            if let Ok(path) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                let file = PathBuf::from(OsString::from_wide(path.as_wide()));
                CoTaskMemFree(Some(path.0.cast()));
                if file.is_absolute() && file.exists() {
                    files.push(file);
                }
            }
        }
        Ok(Some(files))
    }
}

fn explorer_files(root: HWND) -> windows::core::Result<Vec<PathBuf>> {
    unsafe {
        let windows: IShellWindows = CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)?;
        if matches!(window_class(root).as_str(), "Progman" | "WorkerW") {
            let mut hwnd = 0;
            let desktop = windows.FindWindowSW(
                &VARIANT::from(0i32),
                &VARIANT::default(),
                SWC_DESKTOP,
                &mut hwnd,
                SWFO_NEEDDISPATCH,
            )?;
            return Ok(shell_view(&desktop, None)?.unwrap_or_default());
        }
        for index in 0..windows.Count()? {
            let Ok(item) = windows.Item(&VARIANT::from(index)) else {
                continue;
            };
            let Ok(owner) = item.cast::<IWebBrowserApp>().and_then(|b| b.HWND()) else {
                continue;
            };
            if owner.0 as u32 != root.0 as u32 {
                continue;
            }
            if let Some(files) = shell_view(&item, Some(root))? {
                return Ok(files);
            }
        }
        Ok(Vec::new())
    }
}

pub(super) fn process_path(pid: u32, data: &mut [u16]) -> Option<PathBuf> {
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut len = data.len() as u32;
        let result = QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(data.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(process);
        result.ok()?;
        Some(OsString::from_wide(&data[..len as usize]).into())
    }
}

/// Snapshot the invoking window before entering a separate COM apartment.
pub fn selected_files() -> Result<Vec<PathBuf>, String> {
    let mut pid = 0;
    let root = unsafe {
        let foreground = GetForegroundWindow();
        if foreground.0.is_null() {
            return Ok(Vec::new());
        }
        let thread = GetWindowThreadProcessId(foreground, Some(&mut pid));
        let mut gui = GUITHREADINFO {
            cbSize: std::mem::size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        let mut root = foreground;
        if GetGUIThreadInfo(thread, &mut gui).is_ok() && !gui.hwndFocus.0.is_null() {
            let owner = GetAncestor(gui.hwndFocus, GA_ROOTOWNER);
            if !owner.0.is_null() {
                root = owner;
                GetWindowThreadProcessId(root, Some(&mut pid));
            }
        }
        root.0 as isize
    };
    std::thread::spawn(move || {
        let root = HWND(root as _);
        let program = process_path(pid, &mut vec![0; 32768]).unwrap_or_default();
        let name = program
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        let apartment = match name.as_str() {
            "dopus.exe" => {
                return file_views::opus(&program, root)
                    .map_err(|e| tr!(directory_opus_selection_read_failed, e))
            }
            "q-dir.exe"
            | "q-dir_x64.exe"
            | "totalcmd.exe"
            | "totalcmd64.exe"
            | "freecommander.exe"
            | "freecommanderxe.exe" => COINIT_MULTITHREADED,
            "explorer.exe" | "" => COINIT_APARTMENTTHREADED,
            _ => return Ok(Vec::new()),
        };
        unsafe {
            CoInitializeEx(None, apartment)
                .ok()
                .map_err(|e| e.to_string())?;
            let files = if apartment == COINIT_MULTITHREADED {
                file_views::accessible(root, pid, name.starts_with("totalcmd"))
                    .map_err(|e| tr!(file_manager_selection_read_failed, e))
            } else {
                explorer_files(root).map_err(|e| tr!(file_explorer_selection_read_failed, e))
            };
            CoUninitialize();
            files
        }
    })
    .join()
    .map_err(|_| tr!(selected_files_read_failed).to_string())?
}
