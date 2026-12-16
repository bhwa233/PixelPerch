use crate::{settings::HotkeySpec, storage};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs, io,
    path::Path,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IconStyle {
    #[default]
    System,
    Rounded,
    Hidden,
}

impl IconStyle {
    pub const ALL: [Self; 3] = [Self::System, Self::Rounded, Self::Hidden];
    pub fn label(self) -> &'static str {
        match self {
            Self::System => crate::i18n::tr("系统", "System"),
            Self::Rounded => crate::i18n::tr("圆角", "Rounded"),
            Self::Hidden => crate::i18n::tr("隐藏", "Hidden"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeepInput {
    #[default]
    Clear,
    OneMinute,
    Always,
}

impl KeepInput {
    pub const ALL: [Self; 3] = [Self::Clear, Self::OneMinute, Self::Always];

    pub fn label(self) -> &'static str {
        use crate::i18n::tr;
        match self {
            Self::Clear => tr("清空", "Clear"),
            Self::OneMinute => tr("保留一分钟", "Keep for one minute"),
            Self::Always => tr("始终保留", "Always keep"),
        }
    }
}

// These are the automatic attachment intervals offered by Pane.
pub const AUTO_ATTACH_SECONDS: [u64; 4] = [0, 1, 3, 5];

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct UsageRecord {
    pub count: u32,
    pub last_used_unix: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AppHotkey {
    pub app_id: String,
    pub name: String,
    pub spec: HotkeySpec,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum QuickLinkKind {
    #[default]
    Url,
    Executable,
    Command,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickLink {
    pub id: String,
    pub name: String,
    pub keyword: String,
    pub kind: QuickLinkKind,
    pub target: String,
    #[serde(default)]
    pub args: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchEngine {
    pub name: String,
    pub keyword: String,
    pub url_template: String,
}

impl SearchEngine {
    pub(crate) fn matches_keyword(&self, keyword: &str) -> bool {
        self.keyword.to_lowercase() == keyword.to_lowercase()
    }

    fn hit(&self, query: &str) -> WebSearchHit {
        // Pane escapes the query as a URI component, including when it appears in a path.
        let encoded = encode_uri_component(query)
            .replace('+', "%20")
            .replace('*', "%2A")
            .replace("%7E", "~");
        WebSearchHit {
            engine: self.name.clone(),
            query: query.to_owned(),
            url: self.url_template.replace("{query}", &encoded),
        }
    }
}

#[derive(Clone, Debug)]
pub struct QuickLinkHit {
    pub name: String,
    pub detail: String,
    pub kind: QuickLinkKind,
    pub target: String,
    pub args: Option<String>,
    pub prompt: Option<QuickLinkPrompt>,
}

#[derive(Clone, Debug)]
pub struct QuickLinkPrompt {
    target: String,
    args: String,
    pub fields: Vec<(String, String)>,
}

fn quick_link_fields() -> &'static regex::Regex {
    static FIELDS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\{([\p{L}_][\p{L}\p{N}_-]{0,39})\}").unwrap()
    });
    &FIELDS
}

impl QuickLink {
    fn hit(&self, query: &str) -> QuickLinkHit {
        let mut fields = Vec::new();
        for template in [&self.target, &self.args] {
            for capture in quick_link_fields().captures_iter(template) {
                let name = &capture[1];
                if !fields.iter().any(|(field, _)| field == name) {
                    fields.push((
                        name.to_owned(),
                        if name == "query" {
                            query.to_owned()
                        } else {
                            String::new()
                        },
                    ));
                }
            }
        }
        let mut hit = QuickLinkHit {
            name: self.name.clone(),
            detail: self.keyword.clone(),
            kind: self.kind,
            target: self.target.clone(),
            args: (!self.args.trim().is_empty()).then(|| self.args.clone()),
            prompt: None,
        };
        if !fields.is_empty() {
            let prompt = QuickLinkPrompt {
                target: self.target.clone(),
                args: self.args.clone(),
                fields,
            };
            if prompt.fields.iter().any(|(_, value)| value.is_empty()) {
                hit.prompt = Some(prompt);
            } else {
                let values = prompt
                    .fields
                    .iter()
                    .map(|(_, value)| value.as_str())
                    .collect::<Vec<_>>();
                hit = hit.expand(&prompt, &values);
            }
        }
        hit
    }
}

impl QuickLinkHit {
    pub fn expand(mut self, prompt: &QuickLinkPrompt, values: &[&str]) -> Self {
        let fields: HashMap<_, _> = prompt
            .fields
            .iter()
            .map(|(key, _)| key.as_str())
            .zip(values.iter().copied())
            .collect();
        let expand = |template: &str, encode| {
            quick_link_fields()
                .replace_all(template, |capture: &regex::Captures<'_>| {
                    let value = fields[&capture[1]];
                    if encode {
                        encode_uri_component(value)
                    } else {
                        value.to_owned()
                    }
                })
                .into_owned()
        };
        self.target = expand(&prompt.target, self.kind == QuickLinkKind::Url);
        self.args = (!prompt.args.trim().is_empty()).then(|| expand(&prompt.args, false));
        self.prompt = None;
        self
    }
}

#[derive(Clone, Debug)]
pub struct WebSearchHit {
    pub engine: String,
    pub query: String,
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherState {
    pub usage: HashMap<String, UsageRecord>,
    pub query_memory: HashMap<String, String>,
    pub aliases: HashMap<String, Vec<String>>,
    pub hidden: HashSet<String>,
    pub pinned: Vec<String>,
    pub app_hotkeys: Vec<AppHotkey>,
    pub quick_links: Vec<QuickLink>,
    pub search_engines: Vec<SearchEngine>,
    pub default_search_engine: Option<String>,
    pub web_search_history: Vec<String>,
    pub remember_web_searches: bool,
    pub web_suggestions: bool,
    pub terminal_history: Vec<String>,
    pub icon_style: IconStyle,
    pub width: f32,
    pub max_rows: usize,
    pub hide_on_blur: bool,
    pub keep_input: KeepInput,
    pub auto_attach_seconds: u64,
}

impl Default for LauncherState {
    fn default() -> Self {
        Self {
            usage: HashMap::new(),
            query_memory: HashMap::new(),
            aliases: HashMap::new(),
            hidden: HashSet::new(),
            pinned: Vec::new(),
            app_hotkeys: Vec::new(),
            quick_links: vec![
                QuickLink {
                    id: "preset-gh".to_owned(),
                    name: "GitHub Repository".to_owned(),
                    keyword: "gh".to_owned(),
                    kind: QuickLinkKind::Url,
                    target: "https://github.com/search?q={query}".to_owned(),
                    args: String::new(),
                },
                QuickLink {
                    id: "preset-cmd".to_owned(),
                    name: "Command Prompt".to_owned(),
                    keyword: "cmd".to_owned(),
                    kind: QuickLinkKind::Executable,
                    target: "cmd.exe".to_owned(),
                    args: "/k {query}".to_owned(),
                },
            ],
            search_engines: vec![
                SearchEngine {
                    name: "Bing".to_owned(),
                    keyword: "bing".to_owned(),
                    url_template: "https://www.bing.com/search?q={query}".to_owned(),
                },
                SearchEngine {
                    name: "Google".to_owned(),
                    keyword: "g".to_owned(),
                    url_template: "https://www.google.com/search?q={query}".to_owned(),
                },
                SearchEngine {
                    name: "Baidu".to_owned(),
                    keyword: "bd".to_owned(),
                    url_template: "https://www.baidu.com/s?wd={query}".to_owned(),
                },
                SearchEngine {
                    name: "GitHub".to_owned(),
                    keyword: "github".to_owned(),
                    url_template: "https://github.com/search?q={query}".to_owned(),
                },
                SearchEngine {
                    name: "Bilibili".to_owned(),
                    keyword: "bili".to_owned(),
                    url_template: "https://search.bilibili.com/all?keyword={query}".to_owned(),
                },
            ],
            default_search_engine: None,
            web_search_history: Vec::new(),
            remember_web_searches: true,
            web_suggestions: false,
            terminal_history: Vec::new(),
            icon_style: IconStyle::System,
            width: 592.0,
            max_rows: 8,
            hide_on_blur: true,
            keep_input: KeepInput::Clear,
            auto_attach_seconds: 3,
        }
    }
}

impl LauncherState {
    pub fn read(data: &Path) -> crate::storage::Result<Self> {
        match fs::read(data.join("launcher-state.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self, data: &Path) -> crate::storage::Result<()> {
        fs::create_dir_all(data)?;
        storage::write_atomic(
            &data.join("launcher-state.json"),
            &serde_json::to_vec_pretty(self)?,
        )?;
        Ok(())
    }

    pub fn record_launch(&mut self, query: &str, app_id: &str) {
        let now = chrono::Utc::now().timestamp();
        let entry = self.usage.entry(app_id.to_owned()).or_default();
        entry.count = entry.count.saturating_add(1);
        entry.last_used_unix = now;
        let normalized = query.trim().to_lowercase();
        if !normalized.is_empty() {
            self.query_memory.insert(normalized, app_id.to_owned());
        }
    }

    pub fn toggle_pin(&mut self, app_id: &str) -> bool {
        if let Some(pos) = self.pinned.iter().position(|id| id == app_id) {
            self.pinned.remove(pos);
            false
        } else {
            self.pinned.push(app_id.to_owned());
            true
        }
    }

    pub fn is_pinned(&self, app_id: &str) -> bool {
        self.pinned.iter().any(|id| id == app_id)
    }

    pub fn set_primary_alias(&mut self, app_id: &str, alias: &str) {
        let alias = alias.trim();
        let list = self.aliases.entry(app_id.to_owned()).or_default();
        if !list.is_empty() {
            list.remove(0);
        }
        if !alias.is_empty() {
            list.retain(|existing| !existing.eq_ignore_ascii_case(alias));
            list.insert(0, alias.to_owned());
        }
        if list.is_empty() {
            self.aliases.remove(app_id);
        }
    }

    pub fn hide(&mut self, app_id: &str) {
        self.hidden.insert(app_id.to_owned());
        self.pinned.retain(|id| id != app_id);
    }

    pub fn set_app_hotkey(&mut self, app_id: String, name: String, spec: Option<HotkeySpec>) {
        self.app_hotkeys.retain(|item| item.app_id != app_id);
        if let Some(spec) = spec {
            self.app_hotkeys.push(AppHotkey { app_id, name, spec });
        }
    }

    pub fn record_terminal(&mut self, command: &str) {
        let command = command.trim();
        if command.is_empty() {
            return;
        }
        self.terminal_history.retain(|item| item != command);
        self.terminal_history.insert(0, command.to_owned());
    }

    pub fn record_web_search(&mut self, query: &str) {
        let query = query.trim();
        if !self.remember_web_searches || query.is_empty() {
            return;
        }
        self.web_search_history.retain(|item| item != query);
        self.web_search_history.insert(0, query.to_owned());
    }

    pub fn learning_bonus(&self, query: &str, app_id: &str) -> i32 {
        let mut bonus = 0i32;
        if self.is_pinned(app_id) {
            bonus += 120;
        }
        if !query.is_empty() && self.query_memory.get(query).is_some_and(|id| id == app_id) {
            bonus += 350;
        }
        if let Some(usage) = self.usage.get(app_id) {
            let count_boost = (usage.count.min(50) * 6) as i32;
            let age_hours = (chrono::Utc::now().timestamp() - usage.last_used_unix).max(0) / 3600;
            let recency = if age_hours < 24 {
                80
            } else if age_hours < 24 * 7 {
                40
            } else {
                10
            };
            bonus += count_boost + recency;
        }
        bonus
    }

    pub fn match_quick_links(&self, raw_query: &str) -> Vec<QuickLinkHit> {
        let trimmed = raw_query.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let lower = trimmed.to_lowercase();
        let (keyword, parameter) = trimmed
            .split_once(char::is_whitespace)
            .unwrap_or((trimmed, ""));
        let keyword = keyword.to_lowercase();
        self.quick_links
            .iter()
            .filter_map(|link| {
                let link_keyword = link.keyword.trim().to_lowercase();
                if !link_keyword.is_empty() && link_keyword == keyword {
                    Some(link.hit(parameter.trim()))
                } else if link.name.to_lowercase().contains(&lower)
                    || link_keyword.starts_with(&lower)
                {
                    Some(link.hit(""))
                } else {
                    None
                }
            })
            .collect()
    }

    pub fn match_web_search(&self, raw_query: &str) -> Option<WebSearchHit> {
        let (keyword, query) = raw_query.trim().split_once(char::is_whitespace)?;
        let engine = self
            .search_engines
            .iter()
            .find(|engine| engine.matches_keyword(keyword))?;
        Some(engine.hit(query.trim_start()))
    }

    pub(crate) fn selected_web_engine(&self) -> Option<&SearchEngine> {
        match &self.default_search_engine {
            Some(keyword) => self
                .search_engines
                .iter()
                .find(|engine| engine.matches_keyword(keyword)),
            // Existing launcher settings used the first entry as the default.
            None => self.search_engines.first(),
        }
    }

    pub fn default_web_search(&self, query: &str) -> Option<WebSearchHit> {
        let q = query.trim();
        if q.is_empty() {
            return None;
        }
        Some(self.selected_web_engine()?.hit(query))
    }
}

pub fn encode_uri_component(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editing_one_app_preserves_other_aliases_and_clears_its_shortcut() {
        let mut state = LauncherState::default();
        state
            .aliases
            .insert("a".into(), vec!["old".into(), "secondary".into()]);
        state.set_primary_alias("b", "other");
        state.set_primary_alias("a", "new");
        assert_eq!(state.aliases["a"], ["new", "secondary"]);
        state.set_primary_alias("a", "");
        assert_eq!(state.aliases["a"], ["secondary"]);
        assert_eq!(state.aliases["b"], ["other"]);
        state.set_app_hotkey("a".into(), "A".into(), HotkeySpec::parse("Ctrl+Alt+1"));
        assert_eq!(state.app_hotkeys.len(), 1);
        state.set_app_hotkey("a".into(), "A".into(), None);
        assert!(state.app_hotkeys.is_empty());
    }

    #[test]
    fn launcher_state_persists_learning_memory_aliases_pins_and_quick_links() {
        let dir = tempfile::tempdir().unwrap();
        let mut state = LauncherState::default();
        state.record_launch("nt", "app:notepad");
        state.set_primary_alias("app:notepad", "editor");
        assert!(state.toggle_pin("app:notepad"));
        state.record_terminal("git status");
        state.record_web_search("rust gpui");
        assert_eq!(state.selected_web_engine().unwrap().keyword, "bing");
        state.default_search_engine = Some("G".to_owned());
        state.save(dir.path()).unwrap();

        let loaded = LauncherState::read(dir.path()).unwrap();
        assert!(loaded.is_pinned("app:notepad"));
        assert!(loaded.learning_bonus("nt", "app:notepad") > 400);
        assert_eq!(loaded.terminal_history, ["git status"]);
        assert_eq!(loaded.web_search_history, ["rust gpui"]);
        let links = loaded.match_quick_links("gh pane rust");
        assert_eq!(links.len(), 1);
        assert!(links[0].target.contains("pane+rust"));
        let web = loaded.match_web_search("g hello world").unwrap();
        assert_eq!(web.engine, "Google");
        assert!(web.url.ends_with("hello%20world"));
        let default_search = loaded.default_web_search(" 字\n+*~ ").unwrap();
        assert_eq!(default_search.engine, "Google");
        assert!(default_search.url.ends_with("%20%E5%AD%97%0A%2B%2A~%20"));
    }
}
