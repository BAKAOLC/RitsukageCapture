use serde_json::{json, Value};

pub fn default_actions() -> Vec<Value> {
    [
        (4, "screenshot", ""),
        (14, "screenshotandcopy", ""),
        (21, "pinclipboard", ""),
        (20, "restorelastpinnedimage", ""),
        (24, "closepinnedimages", ""),
        (25, "togglepinnedimages", ""),
        (0, "selectregion", "Ctrl+Shift+S"),
        (1, "togglerecording", "Ctrl+Shift+A"),
        (8, "openvideorecorder", ""),
    ]
    .into_iter()
    .map(|(kind, name, shortcut)| {
        json!({
            "Id": format!("builtin.{name}"), "Name": "", "Kind": kind, "Shortcut": shortcut,
            "ShowInTray": true, "Enabled": true, "IgnoredPrograms": [],
            "Parameter": "", "PresetName": "", "Arguments": {}, "Script": ""
        })
    })
    .collect()
}
