use ritsukage_locale::tr;
use std::{
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
};
use windows::{
    core::BSTR,
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        System::{
            Com::{CoCreateInstance, CLSCTX_INPROC_SERVER},
            Variant::VT_BSTR,
        },
        UI::{Accessibility::*, WindowsAndMessaging::*},
    },
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

/// Directory Opus publishes the active source tab and its selected files
/// through the copy of DOpusRT installed alongside the running application.
pub(super) fn opus(program: &Path, window: HWND) -> Result<Vec<PathBuf>> {
    let directory = tempfile::tempdir()?;
    let executable = program.with_file_name("dopusrt.exe");
    let query = |command: &str| -> Result<String> {
        let status = Command::new(&executable)
            .current_dir(directory.path())
            .args(["/info", &format!("selection.xml,{command}")])
            .creation_flags(0x08000000)
            .status()?;
        if !status.success() {
            return Err(tr!(directory_opus_exit_status, status).into());
        }
        let xml = directory.path().join("selection.xml");
        let bytes = std::fs::read(&xml)?;
        std::fs::remove_file(&xml)?;
        if let Some(bytes) = bytes.strip_prefix(&[0xff, 0xfe]) {
            let words = bytes
                .as_chunks::<2>()
                .0
                .iter()
                .copied()
                .map(u16::from_le_bytes);
            return Ok(String::from_utf16(&words.collect::<Vec<_>>())?);
        }
        Ok(String::from_utf8(bytes)?)
    };
    fn handle(node: roxmltree::Node<'_, '_>, key: &str) -> Option<usize> {
        let value = node.attribute(key)?;
        let val = value
            .strip_prefix("0x")
            .or_else(|| value.strip_prefix("0X"))?;
        usize::from_str_radix(val, 16).ok()
    }
    fn results<'a>(xml: &'a str, command: &str) -> Result<roxmltree::Document<'a>> {
        let document = roxmltree::Document::parse(xml)?;
        let root = document.root_element();
        if !root.has_tag_name("results")
            || root.attribute("result") != Some("1")
            || root.attribute("command") != Some(command)
        {
            return Err(tr!(directory_opus_invalid_file_list).into());
        }
        Ok(document)
    }
    let paths = query("paths")?;
    let document = results(&paths, "paths")?;
    let mut tabs = document.root_element().children().filter(|n| {
        n.has_tag_name("path")
            && handle(*n, "lister") == Some(window.0 as usize)
            && n.attribute("tab_state") == Some("1")
    });
    let tab = tabs
        .next()
        .and_then(|n| handle(n, "tab"))
        .ok_or(tr!(file_manager_source_tab_missing))?;
    if tab == 0 || tabs.next().is_some() {
        return Err(tr!(file_manager_source_tab_unknown).into());
    }
    let items = query(&format!("listsel,0x{tab:x}"))?;
    let document = results(&items, "listsel")?;
    let items = document
        .root_element()
        .children()
        .find(|n| n.has_tag_name("items"))
        .ok_or(tr!(file_manager_no_files_selected))?;
    if handle(items, "lister") != Some(window.0 as usize) || handle(items, "tab") != Some(tab) {
        return Err(tr!(file_manager_source_tab_changed).into());
    }
    Ok(items
        .children()
        .filter(|item| item.has_tag_name("item"))
        .filter_map(|item| item.attribute("path").map(PathBuf::from))
        .filter(|path| path.is_absolute() && path.exists())
        .collect())
}

struct Pane {
    automation: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    root: IUIAutomationElement,
    view: IUIAutomationElement,
    pid: u32,
}

fn paths(item: &IUIAutomationElement, include_name: bool) -> impl Iterator<Item = PathBuf> + '_ {
    [
        UIA_ValueValuePropertyId,
        UIA_LegacyIAccessibleValuePropertyId,
        UIA_NamePropertyId,
    ]
    .into_iter()
    .take(if include_name { 3 } else { 2 })
    .filter_map(move |id| unsafe {
        let value = item.GetCurrentPropertyValue(id).ok()?;
        if value.vt() != VT_BSTR {
            return None;
        }
        let text = BSTR::try_from(&value).ok()?.to_string();
        let path = PathBuf::from(text.split('\t').next()?);
        path.is_absolute().then_some(path)
    })
}

fn list_class(class: &str) -> bool {
    matches!(class, "SysListView32" | "ListBox" | "TMyListBox")
}

impl Pane {
    fn find_folder(&self) -> Result<PathBuf> {
        if !list_class(&unsafe { self.view.CurrentClassName()? }.to_string()) {
            return Err(tr!(file_list_path_missing).into());
        }
        let mut scope = unsafe { self.walker.GetParentElement(&self.view)? };
        loop {
            let mut folder = None;
            self.collect_folders(&scope, &mut folder)?;
            if let Some(folder) = folder {
                return Ok(folder);
            }
            unsafe {
                if self
                    .automation
                    .CompareElements(&scope, &self.root)?
                    .as_bool()
                {
                    break;
                }
                scope = self.walker.GetParentElement(&scope)?;
            }
        }
        Err(tr!(file_manager_active_pane_path_missing).into())
    }

    fn collect_folders(
        &self,
        element: &IUIAutomationElement,
        folder: &mut Option<PathBuf>,
    ) -> Result<()> {
        unsafe {
            if element.CurrentProcessId()? as u32 != self.pid
                || self
                    .automation
                    .CompareElements(element, &self.view)?
                    .as_bool()
                || element.CurrentIsOffscreen()?.as_bool()
            {
                return Ok(());
            }
            let class = element.CurrentClassName()?.to_string();
            if list_class(&class) {
                return Err(tr!(file_manager_ambiguous_pane_paths).into());
            }
            let control = element.CurrentControlType()?;
            if control == UIA_TreeControlTypeId
                || (control == UIA_EditControlTypeId && element.CurrentIsPassword()?.as_bool())
            {
                return Ok(());
            }
            for mut path in paths(element, class == "ComboBoxEx32") {
                if matches!(path.file_name().and_then(|s| s.to_str()), Some("*" | "*.*")) {
                    path.pop();
                }
                if path.is_dir() {
                    if folder.as_ref().is_some_and(|other| {
                        !other
                            .to_string_lossy()
                            .eq_ignore_ascii_case(&path.to_string_lossy())
                    }) {
                        return Err(tr!(file_manager_active_pane_multiple_folders).into());
                    }
                    *folder = Some(path);
                }
            }
            if control != UIA_ComboBoxControlTypeId {
                let mut child = self.walker.GetFirstChildElement(element);
                while let Ok(current) = child {
                    self.collect_folders(&current, folder)?;
                    child = self.walker.GetNextSiblingElement(&current);
                }
            }
            Ok(())
        }
    }

    fn commander_folder(&self, window: HWND) -> Result<Option<PathBuf>> {
        let query = |control| {
            let mut result = 0;
            unsafe {
                SendMessageTimeoutW(
                    window,
                    0x432,
                    WPARAM(control),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG | SMTO_BLOCK,
                    500,
                    Some(&mut result),
                );
            }
            HWND(result as _)
        };
        unsafe {
            let view = self.view.CurrentNativeWindowHandle()?;
            if view.0.is_null() {
                return Ok(None);
            }
            let path = if query(1) == view {
                query(9)
            } else if query(2) == view {
                query(10)
            } else {
                return Ok(None);
            };
            if path.0.is_null() || GetAncestor(path, GA_ROOTOWNER) != window {
                return Ok(None);
            }
            let element = self.automation.ElementFromHandle(path)?;
            let mut folder = None;
            self.collect_folders(&element, &mut folder)?;
            Ok(folder)
        }
    }
}

/// Q-Dir, FreeCommander and Total Commander expose the focused list through
/// the Windows accessibility API. Never infer the folder from another pane.
pub(super) fn accessible(root: HWND, pid: u32, commander: bool) -> Result<Vec<PathBuf>> {
    unsafe {
        let automation: IUIAutomation =
            CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)?;
        let walker = automation.ControlViewWalker()?;
        let owner = automation.ElementFromHandle(root)?;
        let mut current = automation.GetFocusedElement()?;
        let mut focused = None;
        loop {
            if current.CurrentProcessId()? as u32 != pid {
                return Err(tr!(the_file_list_lost_focus).into());
            }
            let kind = current.CurrentControlType()?;
            if focused.is_none()
                && (kind == UIA_ListControlTypeId || kind == UIA_DataGridControlTypeId)
            {
                if let Ok(selection) = current
                    .GetCurrentPatternAs::<IUIAutomationSelectionPattern>(UIA_SelectionPatternId)
                {
                    focused = Some((current.clone(), selection));
                }
            }
            if automation.CompareElements(&current, &owner)?.as_bool() {
                break;
            }
            current = walker.GetParentElement(&current)?;
        }
        let (view, selection) = focused.ok_or(tr!(focus_the_file_list_first))?;
        let pane = Pane {
            automation,
            walker,
            root: owner,
            view,
            pid,
        };
        let items = selection.GetCurrentSelection()?;
        let mut files = Vec::new();
        let mut folder = None;
        for index in 0..items.Length()? {
            let item = items.GetElement(index)?;
            let kind = item.CurrentControlType()?;
            if item.CurrentProcessId()? as u32 != pid
                || (kind != UIA_ListItemControlTypeId && kind != UIA_DataItemControlTypeId)
            {
                return Err(tr!(file_selection_not_list_item).into());
            }
            if let Some(file) = paths(&item, true).find(|path| path.exists()) {
                files.push(file);
                continue;
            }
            let text = item.CurrentName()?.to_string();
            let name = text.split('\t').next().unwrap_or_default();
            if matches!(name, "" | "." | "..")
                || name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
            {
                return Err(tr!(file_list_invalid_name).into());
            }
            if commander && folder.is_none() {
                folder = pane.commander_folder(root)?;
            }
            let base = match &folder {
                Some(path) => path,
                None => folder.insert(pane.find_folder()?),
            };
            let file = base.join(name);
            if !file.exists() {
                return Err(tr!(file_selection_folder_mismatch).into());
            }
            files.push(file);
        }
        Ok(files)
    }
}
