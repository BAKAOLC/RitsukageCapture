use ritsukage_locale::tr;
use std::{env, io};
use windows_sys::Win32::UI::Shell::{SHChangeNotify, SHCNE_ASSOCCHANGED, SHCNF_IDLIST};
use winreg::{enums::HKEY_CURRENT_USER, RegKey};

const OWNER: &str = "RitsukageCapture.Pin";
const MARKER: &str = "RitsukageCaptureOwner";
const IMAGES: &[&str] = &[
    ".png", ".jpg", ".jpeg", ".gif", ".bmp", ".webp", ".apng", ".tif", ".tiff", ".ico", ".avif",
    ".heic", ".svg",
];

#[derive(Clone, PartialEq)]
struct Entry {
    caption: String,
    command: String,
    icon: String,
}

struct Change {
    key: String,
    before: Option<Entry>,
    after: Option<Entry>,
}

fn changes(mode: u8) -> io::Result<Vec<Change>> {
    if mode > 2 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            tr!(explorer_invalid_menu_mode),
        ));
    }
    let exe = env::current_exe()?;
    let exe = exe.display();
    let pin = Entry {
        caption: tr!(pin_with_ritsukagecapture).into(),
        command: format!("\"{exe}\" pin-files \"%1\""),
        icon: format!("\"{exe}\",0"),
    };
    let root = RegKey::predef(HKEY_CURRENT_USER);
    let keys = IMAGES
        .iter()
        .map(|ext| (format!(r"SystemFileAssociations\{ext}"), 1))
        .chain([("*".to_string(), 2)]);
    let mut changes = Vec::new();
    for (association, target) in keys {
        let key = format!(r"Software\Classes\{association}\shell\{OWNER}");
        let after = (mode == target).then(|| pin.clone());
        let before = match root.open_subkey(&key) {
            Ok(existing) => {
                if existing.get_value::<String, _>(MARKER).ok().as_deref() != Some(OWNER) {
                    if after.is_none() {
                        continue;
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::AlreadyExists,
                        tr!(explorer_menu_item_taken),
                    ));
                }
                Some(Entry {
                    caption: existing.get_value("")?,
                    command: existing.open_subkey("command")?.get_value("")?,
                    icon: existing.get_value("Icon")?,
                })
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => None,
            Err(e) => return Err(e),
        };
        if before != after {
            changes.push(Change { key, before, after });
        }
    }
    Ok(changes)
}

fn write(key: &str, entry: Option<&Entry>) -> io::Result<()> {
    let root = RegKey::predef(HKEY_CURRENT_USER);
    if let Some(entry) = entry {
        let (item, _) = root.create_subkey(key)?;
        item.set_value(MARKER, &OWNER)?;
        item.set_value("", &entry.caption)?;
        item.set_value("Icon", &entry.icon)?;
        item.set_value("MultiSelectModel", &"Player")?;
        item.create_subkey("command")?
            .0
            .set_value("", &entry.command)
    } else {
        match root.delete_subkey_all(key) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

pub fn is_applied(mode: u8) -> io::Result<bool> {
    changes(mode).map(|items| items.is_empty())
}

/// Only invoked after an explicit menu change in the settings window.
pub fn apply(mode: u8, save: impl FnOnce() -> Result<(), String>) -> Result<(), String> {
    let updates = changes(mode).map_err(|e| e.to_string())?;
    if updates.is_empty() {
        return save();
    }
    let mut attempted = 0;
    let result = updates
        .iter()
        .try_for_each(|change| {
            attempted += 1;
            write(&change.key, change.after.as_ref()).map_err(|e| e.to_string())
        })
        .and_then(|_| save());
    if let Err(mut reason) = result {
        for change in updates[..attempted].iter().rev() {
            if let Err(e) = write(&change.key, change.before.as_ref()) {
                reason.push_str(&format!(" · {e}"));
            }
        }
        return Err(reason);
    }
    unsafe {
        SHChangeNotify(
            SHCNE_ASSOCCHANGED as i32,
            SHCNF_IDLIST,
            std::ptr::null(),
            std::ptr::null(),
        );
    }
    Ok(())
}
