use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub host: String,
    pub entry: PathBuf,
    pub runtime: Runtime,
    pub extensions: Extensions,
    pub permissions: Vec<String>,
    #[serde(default)]
    pub hotkeys: Vec<PluginHotkey>,
    #[serde(default)]
    pub sync_settings: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct PluginHotkey {
    pub key: String,
    pub panel: String,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Runtime {
    Stdio,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Extensions {
    pub launcher: Vec<String>,
    pub panels: Vec<String>,
    pub tray_panels: Vec<String>,
    pub tab_panels: BTreeMap<String, String>,
    pub settings: Option<String>,
    pub cards: Vec<String>,
}
