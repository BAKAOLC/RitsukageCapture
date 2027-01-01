use crate::{bool_property, property};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct InputSettings {
    pub shortcuts: BTreeMap<String, Vec<String>>,
    pub mixing_keypad_main_keyboard: bool,
    pub ignored_programs: Vec<String>,
}

impl InputSettings {
    pub(super) fn merge_recording_shortcuts(&mut self) {
        let Some(video) = self.shortcuts.remove("builtin.selection.video.0") else {
            return;
        };
        if !video.iter().any(|key| !key.is_empty()) {
            return;
        }
        let record = self
            .shortcuts
            .entry("builtin.selection.record.0".into())
            .or_insert_with(|| vec!["G".into()]);
        if record.iter().all(String::is_empty) {
            return;
        }
        for key in video {
            if !key.is_empty() && !record.iter().any(|other| other.eq_ignore_ascii_case(&key)) {
                record.push(key);
            }
        }
    }

    pub fn from_legacy(value: &Value) -> Self {
        Self {
            shortcuts: property(value, "SelectionShortcuts")
                .and_then(|value| serde_json::from_value(value.clone()).ok())
                .unwrap_or_default(),
            mixing_keypad_main_keyboard: bool_property(value, "MixingKeypadMainKeyboard")
                .unwrap_or_default(),
            ignored_programs: property(value, "HotkeyPolicy")
                .and_then(|policy| property(policy, "IgnoredPrograms"))
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
        }
    }
    pub fn gestures<'a>(&'a self, id: &str, default: &'a str) -> impl Iterator<Item = &'a str> {
        let custom = self.shortcuts.get(id);
        custom
            .into_iter()
            .flatten()
            .map(String::as_str)
            .chain(custom.is_none().then_some(default))
            .filter(|s| !s.is_empty())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_video_shortcuts_extend_record_unless_disabled() {
        let mut input = InputSettings::default();
        let record = "builtin.selection.record.0";
        let video = "builtin.selection.video.0";
        for (previous, expected) in [
            (None, vec!["G", "F7"]),
            (Some(vec!["F9".into()]), vec!["F9", "F7"]),
            (Some(vec![]), vec![]),
        ] {
            if let Some(keys) = previous {
                input.shortcuts.insert(record.into(), keys);
            }
            input.shortcuts.insert(video.into(), vec!["F7".into()]);
            input.merge_recording_shortcuts();
            assert_eq!(input.shortcuts[record], expected);
            assert!(!input.shortcuts.contains_key(video));
        }
    }
}
