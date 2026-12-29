use crate::{i18n::Language, storage};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN, VK_SPACE,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModuleId {
    Launcher,
    Clipboard,
    Notes,
    Screenshots,
}

impl ModuleId {
    pub const ALL: [Self; 4] = [
        Self::Launcher,
        Self::Clipboard,
        Self::Notes,
        Self::Screenshots,
    ];

    pub fn label(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            Self::Launcher => tr("启动器", "Launcher"),
            Self::Clipboard => tr("剪贴板", "Clipboard"),
            Self::Notes => tr("便签", "Notes"),
            Self::Screenshots => tr("截图与 OCR", "Screenshots & OCR"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];
    pub fn label(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            Self::System => tr("跟随系统", "System"),
            Self::Light => tr("浅色", "Light"),
            Self::Dark => tr("深色", "Dark"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HotkeySpec {
    pub modifiers: u32,
    pub vk: u32,
}

impl HotkeySpec {
    // The six left/right modifier codes accepted by Pane's DoubleTap recognizer.
    const DOUBLE_TAP_NAMES: [&str; 6] = [
        "Left Shift",
        "Right Shift",
        "Left Ctrl",
        "Right Ctrl",
        "Left Alt",
        "Right Alt",
    ];

    pub fn is_disabled(self) -> bool { self.modifiers == 0 && self.vk == 0 }

    pub fn new(modifiers: u32, vk: u32) -> Self {
        Self { modifiers, vk }
    }

    pub fn double_tap_key(self) -> Option<u32> {
        (self.modifiers == 0 && (0xA0..=0xA5).contains(&self.vk)).then_some(self.vk)
    }

    pub fn parse_double_tap(text: &str) -> Option<Self> {
        let key = text.trim().strip_suffix("×2")?.trim_end();
        let index = Self::DOUBLE_TAP_NAMES
            .iter()
            .position(|name| name.eq_ignore_ascii_case(key))?;
        Some(Self::new(0, 0xA0 + index as u32))
    }

    pub fn format(self) -> String {
        if self.is_disabled() { return "Off".into(); }
        if let Some(key) = self.double_tap_key() {
            return format!("{} ×2", Self::DOUBLE_TAP_NAMES[(key - 0xA0) as usize]);
        }
        let mut parts = Vec::new();
        if self.modifiers & MOD_CONTROL != 0 {
            parts.push("Ctrl".to_owned());
        }
        if self.modifiers & MOD_ALT != 0 {
            parts.push("Alt".to_owned());
        }
        if self.modifiers & MOD_SHIFT != 0 {
            parts.push("Shift".to_owned());
        }
        if self.modifiers & MOD_WIN != 0 {
            parts.push("Win".to_owned());
        }
        let key = match self.vk {
            v if v == u32::from(VK_SPACE) => "Space".to_owned(),
            0x30..=0x39 | 0x41..=0x5A => char::from(self.vk as u8).to_string(),
            0x70..=0x87 => format!("F{}", self.vk - 0x6F),
            other => format!("VK_{other:#X}"),
        };
        parts.push(key);
        parts.join("+")
    }

    pub fn is_combination(self) -> bool {
        // Match the recorder: a keyboard key plus a modifier. Mouse buttons
        // and modifier-only gestures use separate Windows input paths.
        self.modifiers != 0
            && self.modifiers & !(MOD_CONTROL | MOD_ALT | MOD_SHIFT | MOD_WIN) == 0
            && (1..=0xfe).contains(&self.vk)
            && !matches!(self.vk, 1 | 2 | 4..=6 | 0x10..=0x12 | 0x5b | 0x5c | 0xa0..=0xa5)
    }

    pub fn parse(text: &str) -> Option<Self> {
        if text.trim().eq_ignore_ascii_case("off") { return Some(Self::new(0, 0)); }
        let mut modifiers = 0u32;
        let mut vk = None;
        for part in text.split('+').map(str::trim) {
            match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => modifiers |= MOD_CONTROL,
                "alt" => modifiers |= MOD_ALT,
                "shift" => modifiers |= MOD_SHIFT,
                "win" | "meta" | "super" => modifiers |= MOD_WIN,
                _ if vk.is_some() => return None,
                "space" => vk = Some(u32::from(VK_SPACE)),
                "print screen" | "printscreen" => vk = Some(0x2c),
                other if other.len() == 1 => {
                    let ch = other.as_bytes()[0].to_ascii_uppercase();
                    if ch.is_ascii_alphanumeric() {
                        vk = Some(u32::from(ch));
                    } else {
                        return None;
                    }
                }
                other if other.starts_with('f') && other.len() <= 3 => {
                    let n: u32 = other[1..].parse().ok()?;
                    if (1..=24).contains(&n) {
                        vk = Some(0x6F + n);
                    } else {
                        return None;
                    }
                }
                other if other.starts_with("vk_0x") => {
                    let key = u32::from_str_radix(&other[5..], 16).ok()?;
                    if !(1..=0xFE).contains(&key) {
                        return None;
                    }
                    vk = Some(key);
                }
                _ => return None,
            }
        }
        let spec = Self { modifiers, vk: vk? };
        spec.is_combination().then_some(spec)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct HotkeysConfig {
    pub launcher: HotkeySpec,
    pub clipboard: HotkeySpec,
    pub notes: HotkeySpec,
    pub words: Option<HotkeySpec>,
    pub screenshots: HotkeySpec,
    pub screenshot_history: HotkeySpec,
    pub desktop_cards: HotkeySpec,
    pub pause_double_tap_in_fullscreen: bool,
}

impl HotkeysConfig {
    pub fn bindings(&self) -> impl Iterator<Item = HotkeySpec> {
        [
            self.launcher,
            self.clipboard,
            self.notes,
            self.screenshots,
            self.screenshot_history,
            self.desktop_cards,
        ]
        .into_iter()
        .chain(self.words)
        .filter(|spec| !spec.is_disabled())
    }

    pub fn validate(
        &self,
        other: impl IntoIterator<Item = HotkeySpec>,
    ) -> Result<(), &'static str> {
        for (index, spec) in self.bindings().enumerate() {
            if spec == HotkeySpec::new(MOD_WIN, u32::from(b'V')) {
                return Err(crate::i18n::tr(
                    "请在剪贴板设置中接管 Win+V",
                    "Use the Clipboard setting to take over Win+V",
                ));
            }
            if self.bindings().take(index).any(|other| other == spec) {
                return Err(crate::i18n::tr(
                    "这个组合键已分配",
                    "This shortcut is already assigned",
                ));
            }
        }
        if other
            .into_iter()
            .any(|spec| self.bindings().any(|key| key == spec))
        {
            return Err(crate::i18n::tr(
                "这个组合键已分配",
                "This shortcut is already assigned",
            ));
        }
        Ok(())
    }
}

impl Default for HotkeysConfig {
    fn default() -> Self {
        Self {
            launcher: HotkeySpec::new(MOD_ALT, u32::from(VK_SPACE)),
            clipboard: HotkeySpec::new(MOD_ALT, u32::from(b'V')),
            notes: HotkeySpec::new(MOD_CONTROL | MOD_ALT, u32::from(b'N')),
            words: None,
            screenshots: HotkeySpec::new(MOD_ALT, u32::from(b'A')),
            screenshot_history: HotkeySpec::new(MOD_CONTROL | MOD_ALT, u32::from(b'A')),
            desktop_cards: HotkeySpec::new(MOD_CONTROL | MOD_ALT, u32::from(b'D')),
            pause_double_tap_in_fullscreen: true,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WordsJoinMode {
    #[default]
    Smart,
    Space,
    None,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WordsSettings {
    pub close_after_copy: bool,
    pub drag_punctuation: bool,
    pub join: WordsJoinMode,
}

impl Default for WordsSettings {
    fn default() -> Self {
        Self {
            close_after_copy: true,
            drag_punctuation: false,
            join: WordsJoinMode::Smart,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateSettings {
    pub auto_update: bool,
    pub install_on_startup: bool,
    pub mirror_url: String,
    pub ignored_version: Option<String>,
}

impl Default for UpdateSettings {
    fn default() -> Self {
        Self {
            auto_update: true,
            install_on_startup: false,
            mirror_url: String::new(),
            ignored_version: None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TranslationTarget {
    #[default]
    Auto,
    Chinese,
    English,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HostSettings {
    pub version: u32,
    pub language: Language,
    pub theme: ThemeMode,
    pub accent_color: String,
    pub follow_island: bool,
    pub window_opacity: u8,
    pub window_blur: bool,
    pub font_family: String,
    pub start_with_windows: bool,
    pub show_tray_icon: bool,
    pub show_card_desktop_trigger: bool,
    pub translation_target: TranslationTarget,
    pub translate_from_launcher: bool,
    pub prewarm_capture: bool,
    pub large_files_directory: Option<PathBuf>,
    #[serde(deserialize_with = "deserialize_modules")]
    pub modules: BTreeMap<ModuleId, bool>,
    pub hotkeys: HotkeysConfig,
    pub words: WordsSettings,
    pub update: UpdateSettings,
}

// Existing settings and cloud snapshots may still contain removed modules.
fn deserialize_modules<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<BTreeMap<ModuleId, bool>, D::Error> {
    let mut modules = serde_json::Map::<String, serde_json::Value>::deserialize(deserializer)?;
    modules.remove("gestures");
    modules.remove("traffic");
    modules.remove("ai");
    modules.remove("folder-jump");
    modules.remove("words");
    serde_json::from_value(serde_json::Value::Object(modules)).map_err(serde::de::Error::custom)
}

impl Default for HostSettings {
    fn default() -> Self {
        let mut modules = BTreeMap::new();
        for id in ModuleId::ALL {
            modules.insert(id, true);
        }
        Self {
            version: 1,
            language: Language::Auto,
            theme: ThemeMode::System,
            accent_color: "#2BE4EA".to_owned(),
            follow_island: true,
            window_opacity: 58,
            window_blur: true,
            font_family: "MiSans".to_owned(),
            start_with_windows: false,
            show_tray_icon: true,
            show_card_desktop_trigger: true,
            translation_target: TranslationTarget::Auto,
            translate_from_launcher: true,
            prewarm_capture: true,
            large_files_directory: None,
            modules,
            hotkeys: HotkeysConfig::default(),
            words: WordsSettings::default(),
            update: UpdateSettings::default(),
        }
    }
}

impl HostSettings {
    pub fn read(data: &Path) -> crate::storage::Result<Self> {
        let path = data.join("host-settings.json");
        let mut settings: Self = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(error) => return Err(error.into()),
        };
        if settings.version != 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Unsupported settings version {}", settings.version),
            )
            .into());
        }
        for id in ModuleId::ALL {
            settings.modules.entry(id).or_insert(true);
        }
        Ok(settings)
    }

    pub fn save(&self, data: &Path) -> crate::storage::Result<()> {
        self.save_with_sync(data, true)
    }

    pub(crate) fn save_with_sync(
        &self,
        data: &Path,
        queue_sync: bool,
    ) -> crate::storage::Result<()> {
        let _write = SETTINGS_WRITE
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?;
        fs::create_dir_all(data)?;
        let mut value = serde_json::to_value(self)?;
        let path = data.join("host-settings.json");
        match fs::read(&path) {
            Ok(bytes) => {
                let previous: serde_json::Value = serde_json::from_slice(&bytes)?;
                if let Some(pending) = previous.get("pending_sync") {
                    let pending: BTreeMap<String, serde_json::Value> =
                        serde_json::from_value(pending.clone())?;
                    value["pending_sync"] = serde_json::to_value(pending)?;
                }
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        if queue_sync && let Some(credentials) = crate::sync::StoredCredentials::read(data)? {
            // Keep local settings and their upload intent in the same atomic file.
            if value.get("pending_sync").is_none() {
                value["pending_sync"] = serde_json::json!({});
            }
            value["pending_sync"][credentials.context_id()] = self.sync_allowlist();
        }
        storage::write_atomic(&path, &serde_json::to_vec_pretty(&value)?)?;
        Ok(())
    }

    pub fn module_enabled(&self, id: ModuleId) -> bool {
        self.modules.get(&id).copied().unwrap_or(true)
    }

    pub fn set_module_enabled(&mut self, id: ModuleId, enabled: bool) {
        self.modules.insert(id, enabled);
    }

    /// Returns allowlisted syncable settings fields (excluding device-local paths & window bounds).
    pub fn sync_allowlist(&self) -> serde_json::Value {
        serde_json::json!({
            "language": self.language,
            "theme": self.theme,
            "accent_color": self.accent_color,
            "follow_island": self.follow_island,
            "window_opacity": self.window_opacity,
            "window_blur": self.window_blur,
            "font_family": self.font_family,
            "modules": self.modules,
            "words": self.words,
        })
    }

    pub fn apply_sync_allowlist(&mut self, value: &serde_json::Value) {
        let Some(obj) = value.as_object() else {
            return;
        };
        if let Some(v) = obj
            .get("language")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
        {
            self.language = v;
        }
        if let Some(v) = obj
            .get("theme")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
        {
            self.theme = v;
        }
        if let Some(v) = obj.get("accent_color").and_then(|v| v.as_str()) {
            self.accent_color = v.to_owned();
        }
        if let Some(v) = obj.get("follow_island").and_then(|v| v.as_bool()) {
            self.follow_island = v;
        }
        if let Some(v) = obj.get("window_blur").and_then(|v| v.as_bool()) {
            self.window_blur = v;
        }
        if let Some(v) = obj.get("window_opacity").and_then(|v| v.as_u64()) {
            self.window_opacity = v.clamp(35, 100) as u8;
        }
        if let Some(v) = obj.get("font_family").and_then(|v| v.as_str()) {
            self.font_family = v.to_owned();
        }
        if let Some(v) = obj
            .get("modules")
            .and_then(|v| deserialize_modules(v.clone()).ok())
        {
            for (k, val) in v {
                self.modules.insert(k, val);
            }
        }
        if let Some(v) = obj
            .get("words")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
        {
            self.words = v;
        }
    }

    pub fn validate_large_files_dir(dir: &Path) -> io::Result<()> {
        if !dir.is_absolute() {
            return Err(io::Error::other(
                "Large files directory must be an absolute path",
            ));
        }
        fs::create_dir_all(dir)?;
        let probe = tempfile::NamedTempFile::new_in(dir)?;
        drop(probe);
        Ok(())
    }
}

pub(crate) static SETTINGS_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabled_shortcuts_are_preserved_but_do_not_conflict() {
        let off = HotkeySpec::parse("Off").unwrap();
        assert!(off.is_disabled());
        assert_eq!(off.format(), "Off");
        let config = HotkeysConfig { launcher: off, clipboard: off, ..HotkeysConfig::default() };
        assert_eq!(config.bindings().count(), 4);
        assert!(config.validate([off]).is_ok());
        let parsed: HotkeysConfig = serde_json::from_value(serde_json::to_value(&config).unwrap()).unwrap();
        assert_eq!(config, parsed);
        assert_eq!(HotkeySpec::parse("Ctrl+Print Screen"), Some(HotkeySpec::new(MOD_CONTROL, 0x2c)));
    }

    #[test]
    fn obsolete_glass_settings_are_ignored_on_disk_and_sync() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = serde_json::json!({"transparency": false, "glass_dark": {"backdrop": "none"}, "theme":"dark"});
        fs::write(dir.path().join("host-settings.json"), legacy.to_string()).unwrap();
        let mut settings = HostSettings::read(dir.path()).unwrap();
        settings.apply_sync_allowlist(&legacy);
        let shared = settings.sync_allowlist();
        assert_eq!(shared["theme"], "dark");
        assert!(shared.get("transparency").is_none());
        assert!(shared.get("glass_dark").is_none());
    }

    #[test]
    fn removed_module_does_not_block_other_settings_on_disk_or_sync() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = serde_json::json!({"modules": {"traffic": true, "notes": false}});
        fs::write(dir.path().join("host-settings.json"), legacy.to_string()).unwrap();
        let settings = HostSettings::read(dir.path()).unwrap();
        assert!(!settings.module_enabled(ModuleId::Notes));
        assert!(
            settings.sync_allowlist()["modules"]
                .get("traffic")
                .is_none()
        );

        let mut synced = HostSettings::default();
        synced.apply_sync_allowlist(&legacy);
        assert!(!synced.module_enabled(ModuleId::Notes));
    }

    #[test]
    fn host_settings_roundtrip_and_sync_allowlist_preserve_local_paths() {
        let dir = tempfile::tempdir().unwrap();
        let mut settings = HostSettings {
            language: Language::ZhHans,
            theme: ThemeMode::Dark,
            large_files_directory: Some(dir.path().join("assets")),
            ..Default::default()
        };
        settings.set_module_enabled(ModuleId::Screenshots, false);
        settings.save(dir.path()).unwrap();

        let loaded = HostSettings::read(dir.path()).unwrap();
        assert_eq!(loaded.language, Language::ZhHans);
        assert_eq!(loaded.theme, ThemeMode::Dark);
        assert!(!loaded.module_enabled(ModuleId::Screenshots));
        assert!(loaded.module_enabled(ModuleId::Launcher));

        let synced = loaded.sync_allowlist();
        assert!(synced.get("large_files_directory").is_none());
        let mut other = HostSettings {
            large_files_directory: Some(PathBuf::from(r"D:\LocalOnly")),
            ..Default::default()
        };
        other.apply_sync_allowlist(&synced);
        assert_eq!(other.language, Language::ZhHans);
        assert_eq!(
            other.large_files_directory,
            Some(PathBuf::from(r"D:\LocalOnly"))
        );

        let parsed = HotkeySpec::parse("Ctrl+Alt+Space").unwrap();
        assert_eq!(parsed.format(), "Ctrl+Alt+Space");
    }

    #[test]
    fn shortcuts_distinguish_combinations_from_double_taps_and_conflicts() {
        for raw in [
            "A",
            "Space",
            "Ctrl+A+B",
            "Ctrl++A",
            "Alt+VK_0x01",
            "Ctrl+VK_0xA0",
            "VK_0xA0",
            "Left Shift ×2",
        ] {
            assert!(HotkeySpec::parse(raw).is_none(), "{raw}");
        }
        let double = HotkeySpec::parse_double_tap("Left Shift ×2").unwrap();
        assert_eq!(double.double_tap_key(), Some(0xa0));
        for raw in ["Ctrl+Alt+A", "Shift+F24", "Win+VK_0xBA"] {
            assert_eq!(HotkeySpec::parse(raw).unwrap().format(), raw);
        }
        let mut config = HotkeysConfig::default();
        assert!(config.validate([]).is_ok());
        assert!(config.validate([config.notes]).is_err());
        config.words = Some(config.desktop_cards);
        assert!(config.validate([]).is_err());
        config.words = HotkeySpec::parse("Win+V");
        assert!(config.validate([]).is_err());
    }

    #[test]
    fn missing_settings_use_defaults_but_damaged_settings_remain_untouched() {
        let dir = tempfile::tempdir().unwrap();
        assert!(HostSettings::read(dir.path()).is_ok());
        let path = dir.path().join("host-settings.json");
        fs::write(&path, b"{broken settings").unwrap();
        assert!(HostSettings::read(dir.path()).is_err());
        assert_eq!(fs::read(&path).unwrap(), b"{broken settings");
        fs::write(&path, br#"{"version":2}"#).unwrap();
        assert!(HostSettings::read(dir.path()).is_err());
        assert_eq!(fs::read(&path).unwrap(), br#"{"version":2}"#);
    }
}
