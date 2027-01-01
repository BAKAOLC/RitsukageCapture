use crate::{bool_property, property};
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MouseBinding {
    #[serde(alias = "ActionId", alias = "actionId")]
    pub action_id: String,
    #[serde(alias = "Gesture")]
    pub gesture: String,
    #[serde(alias = "Enabled")]
    pub enabled: bool,
}
impl Default for MouseBinding {
    fn default() -> Self {
        Self {
            action_id: String::new(),
            gesture: String::new(),
            enabled: true,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GlobalMouseSettings {
    pub bindings: Vec<MouseBinding>,
    pub ignored_programs: Vec<String>,
    pub show_mask: bool,
}
impl GlobalMouseSettings {
    pub fn from_legacy(value: &Value) -> Self {
        Self {
            bindings: property(value, "GlobalMouseBindings")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|v| serde_json::from_value::<MouseBinding>(v.clone()).ok())
                .filter(|binding| !binding.action_id.is_empty())
                .collect(),
            ignored_programs: property(value, "GlobalMouseIgnoredPrograms")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default(),
            show_mask: bool_property(value, "GlobalMouseShowMask").unwrap_or_default(),
        }
    }
}
