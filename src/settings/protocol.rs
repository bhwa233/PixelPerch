//! Owned settings descriptions shared by the native window and its companion.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Request {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub value: Value,
    #[serde(default)]
    pub chinese: bool,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Response {
    pub rows: Vec<Setting>,
    pub status: Option<String>,
    pub busy: bool,
    #[serde(default)]
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Setting {
    pub id: String,
    /// Stable English category name, also used by the native settings model.
    pub section: String,
    pub title: String,
    pub description: String,
    pub keywords: String,
    pub kind: Kind,
    pub value: Value,
    pub options: Vec<(String, Value)>,
    pub default: Option<Value>,
    pub enabled: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub enum Kind {
    Toggle,
    Choice,
    Text,
    Hotkey,
    Action,
    Info,
}

impl Setting {
    #[allow(dead_code)] // Used by the native renderer, not the companion adapter.
    pub fn text(&self) -> String {
        match &self.value {
            Value::String(s) => s.clone(),
            Value::Null => String::new(),
            v => v.to_string(),
        }
    }
}
