use super::property;
use chrono::{DateTime, Local};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopToolbarMode {
    FloatingBall,
    Toolbar,
    #[default]
    Disabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolbarItem {
    Screenshot,
    Pin,
    Delayed,
    Ocr,
    Scroll,
    Record,
    Translate,
    Table,
    Formula,
}

use ToolbarItem::*;

const ITEMS: [ToolbarItem; 9] = [
    Screenshot, Pin, Delayed, Ocr, Scroll, Record, Translate, Table, Formula,
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DesktopToolbarPreferences {
    pub mode: DesktopToolbarMode,
    pub primary: Vec<ToolbarItem>,
    pub more: Vec<ToolbarItem>,
    pub left: Option<i32>,
    pub top: Option<i32>,
    hidden_until: Option<i64>,
}

impl Default for DesktopToolbarPreferences {
    fn default() -> Self {
        Self {
            mode: DesktopToolbarMode::Disabled,
            primary: vec![Screenshot, Pin, Ocr, Scroll, Record],
            more: vec![Delayed, Translate, Table, Formula],
            left: None,
            top: None,
            hidden_until: None,
        }
    }
}

impl DesktopToolbarPreferences {
    pub fn set_mode(&mut self, mode: DesktopToolbarMode) {
        self.mode = mode;
        self.hidden_until = None;
    }

    pub fn hide_today(&mut self) {
        let tomorrow = Local::now().date_naive().succ_opt().unwrap();
        self.hidden_until = (0..24)
            .find_map(|hour| {
                tomorrow
                    .and_hms_opt(hour, 0, 0)?
                    .and_local_timezone(Local)
                    .earliest()
            })
            .map(|t| t.timestamp());
    }

    pub fn hidden_for(&self) -> Option<Duration> {
        let seconds = self.hidden_until? - Local::now().timestamp();
        (seconds > 0).then(|| Duration::from_secs(seconds as u64))
    }

    pub fn hidden_items(&self) -> Vec<ToolbarItem> {
        ITEMS
            .into_iter()
            .filter(|id| !self.primary.contains(id) && !self.more.contains(id))
            .collect()
    }

    pub fn from_legacy(value: &Value) -> Self {
        let Some(prefs) = property(value, "System").and_then(|s| property(s, "DesktopToolbar"))
        else {
            return Self::default();
        };
        let defaults = Self::default();
        let mode = match property(prefs, "Mode") {
            Some(v)
                if v == 0
                    || v.as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case("FloatingBall")) =>
            {
                DesktopToolbarMode::FloatingBall
            }
            Some(v)
                if v == 1
                    || v.as_str()
                        .is_some_and(|n| n.eq_ignore_ascii_case("Toolbar")) =>
            {
                DesktopToolbarMode::Toolbar
            }
            _ => DesktopToolbarMode::Disabled,
        };
        let mut seen = Vec::with_capacity(ITEMS.len());
        let mut items = |name, fallback| {
            let mut group: Vec<ToolbarItem> = match property(prefs, name) {
                None => fallback,
                Some(v) => v
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|id| ToolbarItem::deserialize(id).ok())
                    .collect(),
            };
            group.retain(|id| {
                if seen.contains(id) {
                    return false;
                }
                seen.push(*id);
                true
            });
            group
        };
        let coordinate = |name| i32::try_from(property(prefs, name)?.as_i64()?).ok();
        Self {
            mode,
            primary: items("Primary", defaults.primary),
            more: items("More", defaults.more),
            left: coordinate("Left"),
            top: coordinate("Top"),
            hidden_until: property(prefs, "HiddenUntil")
                .and_then(Value::as_str)
                .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
                .map(|t| t.timestamp()),
        }
    }
}
