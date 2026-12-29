//! Shared adapter for the managed settings window and the parent IPC bridge.

use super::*;
use super::super::ipc::settings_protocol::{Kind, Request, Response, Setting};
use serde_json::{Value, json};
use std::sync::mpsc::Sender;

struct RecordingLease(u64);
impl Global for RecordingLease {}

pub(crate) fn handle(request: Request, reply: Option<Sender<Response>>, cx: &mut App) {
    let result = ensure_settings_window(cx).and_then(|(handle, view)| {
        handle.update(cx, |_, window, cx| {
            view.update(cx, |view, cx| {
                let error = view.apply_unified(&request, window, cx).err();
                if let Some(error) = &error { view.status = Some(error.clone()); }
                let mut snapshot = view.unified_snapshot(request.chinese, cx);
                snapshot.error = error;
                snapshot
            }).map_err(|error| error.to_string())
        }).map_err(|error| error.to_string())?
    });
    if let Some(reply) = reply {
        let _ = reply.send(result.unwrap_or_else(|error| Response { status: Some(error.clone()), error: Some(error), ..Response::default() }));
    }
}

struct Catalog {
    chinese: bool,
    rows: Vec<Setting>,
}

impl Catalog {
    fn words(&self, zh: &str, en: &str) -> String {
        if self.chinese { zh } else { en }.to_owned()
    }

    fn add(&mut self, section: &str, id: &str, zh: &str, en: &str, kind: Kind, value: Value) -> &mut Setting {
        let title = self.words(zh, en);
        self.rows.push(Setting {
            id: id.into(), section: section.into(), title,
            description: String::new(), keywords: format!("{zh} {en}"),
            kind, value, options: Vec::new(), default: None, enabled: true,
        });
        self.rows.last_mut().unwrap()
    }

    fn choice(&mut self, section: &str, id: &str, zh: &str, en: &str, value: Value, options: &[(&str, &str, Value)]) {
        let labels = options.iter().map(|(zh, en, value)| (self.words(zh, en), value.clone())).collect();
        self.add(section, id, zh, en, Kind::Choice, value).options = labels;
    }
}

impl SettingsView {
    pub(super) fn unified_snapshot(&self, chinese: bool, cx: &App) -> Response {
        let mut c = Catalog { chinese, rows: Vec::new() };
        let host = &self.host;
        c.add("General", "host.show_card_desktop_trigger", "显示桌面卡片入口", "Desktop cards edge trigger", Kind::Toggle, json!(host.show_card_desktop_trigger));
        let (mode, accent) = super::super::perch::effective_appearance(host, cx);
        c.choice("Appearance", "host.theme", "主题模式", "Theme mode", json!(mode), &[
            ("浅色", "Light", json!("light")), ("深色", "Dark", json!("dark")), ("跟随系统", "System", json!("system")),
        ]);
        c.choice("Appearance", "host.accent_color", "强调色", "Accent color", json!(accent), &[
            ("青色", "Cyan", json!("#2BE4EA")), ("雾蓝", "Mist blue", json!("#5874c9")),
            ("薄荷绿", "Emerald", json!("#34d399")), ("薰衣草紫", "Lavender", json!("#9985de")),
            ("玫瑰红", "Rose", json!("#ef7378")), ("琥珀黄", "Amber", json!("#fbbf24")),
            ("跟随系统", "System", json!("system")), ("极简白", "Monochrome", json!("#fafafa")),
        ]);
        let opacity = c.add("Appearance", "host.window_opacity", "窗口不透明度", "Window opacity", Kind::Choice, json!(host.window_opacity.clamp(35,100)));
        opacity.keywords.push_str(" @slider");
        opacity.options = (35..=100).map(|v| (format!("{v}%"), json!(v))).collect();
        c.add("Appearance", "host.window_blur", "背景模糊", "Background blur", Kind::Toggle, json!(host.window_blur));
        c.add("Appearance", "host.follow_island", "跟随刘海主题", "Match the notch theme", Kind::Toggle, json!(host.follow_island));
        c.add("Appearance", "host.font_family", "浮动面板字体", "Floating panel font", Kind::Text, json!(host.font_family));
        c.add("Translation", "draft.google_key", "Google 翻译 API Key", "Google Translation API key", Kind::Text, Value::Null)
            .description = c.words("使用 Cloud Translation Basic v2，仅在本机加密保存。", "Cloud Translation Basic v2. Encrypted on this device only.");
        c.add("Translation", "google-test", "测试连接", "Test connection", Kind::Action, Value::Null).keywords.push_str(" Google API Key");
        c.choice("Translation", "host.translation_target", "默认目标语言", "Default target language", json!(host.translation_target), &[
            ("自动", "Auto", json!("auto")), ("中文", "Chinese", json!("chinese")), ("英语", "English", json!("english")),
        ]);
        c.add("Translation", "host.translate_from_launcher", "从启动栏自动翻译", "Translate from launcher", Kind::Toggle, json!(host.translate_from_launcher))
            .description = c.words("选择翻译后将原文发送到 Google Cloud", "Selecting Translate sends the text to Google Cloud");
        c.add("Screenshots", "host.prewarm_capture", "截图引擎常驻", "Keep screenshot engine ready", Kind::Toggle, json!(host.prewarm_capture))
            .description = c.words("预加载渲染器，仅在触发截图时采集屏幕", "Preload the renderer. Capture the desktop only on demand.");
        let clipboard = cx.try_global::<super::super::ClipboardWindow>().and_then(|w| w.1.upgrade());
        let mut clipboard_busy = false;
        if let Some(clipboard) = &clipboard {
            let (excluded, win_v, busy) = clipboard.read(cx).unified_preferences();
            clipboard_busy = busy;
            c.add("Clipboard", "clipboard.exclusions", "不记录这些应用的剪贴板", "Skip clipboard from these apps", Kind::Text, json!(excluded.join(", "))).description = c.words("应用程序文件名，以逗号分隔", "Executable names, separated by commas");
            c.add("Keyboard shortcuts", "clipboard.win_v", "使用 Win+V 打开剪贴板", "Open clipboard with Win+V", Kind::Toggle, json!(win_v.enabled)).enabled = !busy && host.module_enabled(ModuleId::Clipboard);
            c.add("Clipboard", "clipboard.system_history", "禁用 Windows 剪贴板历史", "Disable Windows clipboard history", Kind::Toggle, json!(win_v.system_history_disabled)).enabled = win_v.enabled && !busy;
            c.add("Keyboard shortcuts", "fixed.win_v", "Win+V 状态", "Win+V status", Kind::Info, json!(if win_v.restoring { c.words("等待重启 Explorer 后恢复", "Restoring after Explorer restarts") } else if win_v.enabled { c.words("已接管；如未生效，可手动重启 Explorer", "Enabled; restart Explorer manually if pending") } else { c.words("由 Windows 管理", "Managed by Windows") }));
        }
        for (id, zh, en) in [
            (ModuleId::Launcher, "启动器", "Launcher"), (ModuleId::Clipboard, "剪贴板", "Clipboard"),
            (ModuleId::Notes, "便签与桌面卡片", "Notes and desktop cards"), (ModuleId::Screenshots, "截图与 OCR", "Screenshots and OCR"),
        ] {
            let key = serde_json::to_value(id).unwrap().as_str().unwrap().to_owned();
            c.add("Tabs", &format!("host.modules.{key}"), zh, en, Kind::Toggle, json!(host.module_enabled(id)));
        }
        let state = &self.launcher.read(cx).state;
        c.choice("Launcher", "launcher.icon_style", "启动器图标样式", "Launcher icon style", json!(state.icon_style), &[
            ("系统", "System", json!("system")), ("圆角", "Rounded", json!("rounded")), ("隐藏", "Hidden", json!("hidden")),
        ]);
        c.add("Launcher", "launcher.hide_on_blur", "启动器失焦时隐藏", "Hide launcher on focus loss", Kind::Toggle, json!(state.hide_on_blur));
        c.choice("Launcher", "launcher.keep_input", "保留启动器输入", "Keep launcher input", json!(state.keep_input), &[
            ("清空", "Clear", json!("clear")), ("保留一分钟", "One minute", json!("one_minute")), ("始终保留", "Always", json!("always")),
        ]);
        c.choice("Launcher", "launcher.auto_attach_seconds", "自动附加最近的剪贴板条目", "Attach recent clipboard entries", json!(state.auto_attach_seconds), &[
            ("关闭", "Off", json!(0)), ("1 秒内", "Within 1 s", json!(1)), ("3 秒内", "Within 3 s", json!(3)), ("5 秒内", "Within 5 s", json!(5)),
        ]);
        c.add("Launcher", "launcher.width", "启动器宽度（420–1200）", "Launcher width (420–1200)", Kind::Text, json!(state.width));
        c.add("Launcher", "launcher.max_rows", "启动器最大行数（3–16）", "Launcher rows (3–16)", Kind::Text, json!(state.max_rows));
        c.add("Launcher", "launcher.web_suggestions", "在线搜索建议", "Online search suggestions", Kind::Toggle, json!(state.web_suggestions));
        c.add("Launcher", "launcher.remember_web_searches", "记住网页搜索", "Remember web searches", Kind::Toggle, json!(state.remember_web_searches));
        c.add("Launcher", "clear-web-history", "清空网页搜索记录", "Clear web search history", Kind::Action, Value::Null);
        c.add("Launcher", "unhide-apps", "恢复所有隐藏应用", "Restore hidden apps", Kind::Action, Value::Null);
        let engine_options: Vec<_> = state.search_engines.iter().map(|e| (e.name.as_str(), e.name.as_str(), json!(e.keyword))).collect();
        c.choice("Launcher", "launcher.default_search_engine", "默认网页搜索引擎", "Default search engine", json!(state.selected_web_engine().map(|e| &e.keyword)), &engine_options);
        for engine in &state.search_engines {
            c.add("Launcher", &format!("remove-engine:{}", engine.keyword), &format!("移除搜索引擎：{}", engine.name), &format!("Remove search engine: {}", engine.name), Kind::Action, Value::Null).description = format!("{} · {}", engine.keyword, engine.url_template);
        }
        for (id, zh, en, field) in [
            ("draft.engine_name", "新搜索引擎名称", "New search engine name", &self.engine_name),
            ("draft.engine_keyword", "新搜索引擎关键词", "New search engine keyword", &self.engine_keyword),
            ("draft.engine_url", "搜索网址（包含 {query}）", "Search URL (with {query})", &self.engine_url),
            ("draft.ql_name", "新快捷链接名称", "New quick link name", &self.ql_name),
            ("draft.ql_keyword", "新快捷链接关键词", "New quick link keyword", &self.ql_keyword),
            ("draft.ql_target", "新快捷链接网址或路径", "New quick link URL or path", &self.ql_target),
        ] {
            c.add("Launcher", id, zh, en, Kind::Text, json!(field.read(cx).value().as_str()));
        }
        c.add("Launcher", "add-engine", "添加搜索引擎", "Add search engine", Kind::Action, Value::Null);
        c.add("Launcher", "add-link", "添加快捷链接", "Add quick link", Kind::Action, Value::Null);
        for link in &state.quick_links {
            c.add("Launcher", &format!("remove-link:{}", link.id), &format!("移除快捷链接：{}", link.name), &format!("Remove quick link: {}", link.name), Kind::Action, Value::Null).description = format!("{} · {}", link.keyword, link.target);
        }
        let defaults = HotkeysConfig::default();
        for (id, zh, en, spec, default, enabled) in [
            ("launcher", "启动器", "Launcher", host.hotkeys.launcher, defaults.launcher, host.module_enabled(ModuleId::Launcher)),
            ("clipboard", "剪贴板", "Clipboard", host.hotkeys.clipboard, defaults.clipboard, host.module_enabled(ModuleId::Clipboard)),
            ("notes", "便签", "Notes", host.hotkeys.notes, defaults.notes, host.module_enabled(ModuleId::Notes)),
            ("screenshots", "截图与 OCR", "Screenshots and OCR", host.hotkeys.screenshots, defaults.screenshots, host.module_enabled(ModuleId::Screenshots)),
            ("screenshot_history", "截图历史", "Screenshot history", host.hotkeys.screenshot_history, defaults.screenshot_history, host.module_enabled(ModuleId::Screenshots)),
            ("desktop_cards", "桌面卡片", "Desktop cards", host.hotkeys.desktop_cards, defaults.desktop_cards, true),
        ] {
            let scope = c.words(if enabled { "全局" } else { "全局 · 功能未启用" }, if enabled { "Global" } else { "Global · feature disabled" });
            let row = c.add("Keyboard shortcuts", &format!("hotkey.{id}"), zh, en, Kind::Hotkey, json!(spec.format()));
            row.default = Some(json!(default.format()));
            row.description = scope;
        }
        for binding in &state.app_hotkeys {
            let scope = c.words("全局 · 启动指定应用", "Global · launch an app");
            c.add("Keyboard shortcuts", &format!("app-hotkey:{}", binding.app_id), &binding.name, &binding.name, Kind::Hotkey, json!(binding.spec.format())).description = scope;
        }
        for (id, zh, en, scope_zh, scope_en, keys) in [
            ("launcher-secondary", "启动器辅助操作", "Launcher secondary action", "启动器列表", "Launcher list", "Tab"),
            ("clipboard-paste", "粘贴剪贴板条目", "Paste clipboard entry", "剪贴板面板", "Clipboard panel", "Enter / Alt+1 … Alt+9"),
            ("clipboard-plain", "以纯文本粘贴", "Paste plain text", "剪贴板面板", "Clipboard panel", "Shift+Enter"),
            ("clipboard-search", "聚焦剪贴板搜索", "Focus clipboard search", "剪贴板面板", "Clipboard panel", "Ctrl+F"),
            ("clipboard-pin", "固定剪贴板条目", "Pin clipboard entry", "剪贴板面板", "Clipboard panel", "Ctrl+P"),
            ("clipboard-selection", "切换剪贴板条目", "Select clipboard entry", "剪贴板面板", "Clipboard panel", "Up / Down"),
            ("clipboard-launcher", "附加条目到启动器", "Attach entry to launcher", "剪贴板面板", "Clipboard panel", "Tab"),
            ("notes-new", "新建便签", "New note", "便签编辑器", "Notes editor", "Ctrl+N"),
            ("notes-save", "保存便签", "Save note", "便签编辑器和桌面便签", "Notes editor and desktop notes", "Ctrl+S"),
            ("notes-close", "关闭便签", "Close note", "便签编辑器和桌面便签", "Notes editor and desktop notes", "Ctrl+W"),
            ("files-close", "关闭文件或截图面板", "Close file or screenshot panel", "文件和截图面板", "Files and screenshot panels", "Ctrl+W / Esc"),
            ("files-category", "切换文件分类", "Switch file category", "文件面板", "File panel", "Tab / Shift+Tab"),
            ("files-selection", "浏览文件结果", "Browse file results", "文件面板", "File panel", "Up / Down / PageUp / PageDown"),
            ("capture-colour", "复制光标位置颜色", "Copy cursor pixel colour", "截图选区 · C 为 HEX，Shift+C 为 RGB", "Capture selection · C for HEX, Shift+C for RGB", "C / Shift+C"),
            ("capture-scroll", "完成或暂停滚动截图", "Finish or pause scrolling capture", "滚动截图 · Enter 完成，Space 暂停，Esc 取消", "Scrolling capture · Enter finishes, Space pauses, Esc cancels", "Enter / Space / Esc"),
            ("capture-undo", "撤销或重做截图编辑", "Undo or redo capture edits", "截图编辑器", "Capture editor", "Ctrl+Z / Ctrl+Y"),
            ("capture-save", "保存截图", "Save capture", "截图编辑器", "Capture editor", "Ctrl+S"),
            ("capture-copy", "复制截图", "Copy capture", "截图编辑器", "Capture editor", "Ctrl+C / Enter"),
            ("capture-tool", "切换截图标注工具", "Switch capture annotation tool", "选择 / 形状 / 箭头 / 直线 / 画笔 / 文本", "Select / shape / arrow / line / pen / text", "V / R / A / L / P / T"),
            ("form-focus", "切换输入框", "Move between inputs", "功能内表单", "Forms", "Tab / Shift+Tab"),
            ("file-dialog", "文件对话框辅助操作", "File dialog secondary action", "文件面板", "File panel", "Shift+Enter"),
            ("quit", "退出浮动面板服务", "Quit floating panel service", "浮动面板", "Floating panels", "Ctrl+Q"),
        ] {
            let scope = c.words(scope_zh, scope_en);
            c.add("Keyboard shortcuts", &format!("fixed.{id}"), zh, en, Kind::Info, json!(keys)).description = scope;
        }
        for (id, zh, en, input) in [
            ("draft.sync_server", "配对网站地址", "Pairing site address", &self.sync_server),
            ("draft.sync_device", "同步设备名称", "Sync device name", &self.sync_device),
        ] {
            c.add("Cloud sync", id, zh, en, Kind::Text, json!(input.read(cx).value().as_str()));
        }
        // Pairing codes are never returned in snapshots, logs or status messages.
        c.add("Cloud sync", "draft.sync_code", "六位配对码", "Six-digit pairing code", Kind::Text, json!(""));
        let paired = self.sync_creds.as_ref().map(|c| c.device_name.clone()).unwrap_or_else(|| c.words("尚未配对", "Not paired"));
        c.add("Cloud sync", "sync-state", "设备配对状态", "Device pairing", Kind::Info, json!(paired));
        c.add("Cloud sync", "pair", "配对设备", "Pair device", Kind::Action, Value::Null).enabled = !self.busy;
        for (id, zh, en) in [("sync", "立即同步", "Sync now"), ("revoke", "撤销设备配对", "Unpair device"), ("conflicts", "检查便签冲突", "Review note conflicts")] {
            c.add("Cloud sync", id, zh, en, Kind::Action, Value::Null).enabled = self.sync_creds.is_some() && !self.busy;
        }
        for (index, conflict) in self.note_conflicts.iter().enumerate() {
            for (choice, zh, en) in [("local", "保留本地", "Keep local"), ("remote", "采用远端", "Use remote"), ("both", "保留双方", "Keep both")] {
                let title_zh = format!("便签冲突 {}：{zh}", index + 1);
                let title_en = format!("Note conflict {}: {en}", index + 1);
                let row = c.add("Cloud sync", &format!("conflict:{index}:{choice}"), &title_zh, &title_en, Kind::Action, Value::Null);
                row.description = conflict.local.title.clone();
                row.enabled = !self.busy;
            }
        }
        c.add("Data & about", "host.large_files_directory", "浮动面板大文件目录", "Floating panel large files folder", Kind::Text, json!(host.large_files_directory.as_ref().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default()));
        for (id, zh, en, checked) in [
            ("settings", "备份设置", "Back up settings", self.backup_scope.settings),
            ("launcher", "备份启动器", "Back up launcher", self.backup_scope.launcher),
            ("clipboard", "备份剪贴板", "Back up clipboard", self.backup_scope.clipboard),
            ("notes", "备份便签", "Back up notes", self.backup_scope.notes),
            ("screenshots_ocr", "备份截图与 OCR", "Back up screenshots and OCR", self.backup_scope.screenshots_ocr),
            ("ai_config", "备份 AI 配置", "Back up AI configuration", self.backup_scope.ai_config),
            ("desktop_cards", "备份桌面卡片", "Back up desktop cards", self.backup_scope.desktop_cards),
        ] { c.add("Data & about", &format!("backup.{id}"), zh, en, Kind::Toggle, json!(checked)); }
        for (id, zh, en) in [("export", "导出浮动面板备份", "Export floating panel backup"), ("import", "恢复浮动面板备份", "Restore floating panel backup"), ("crash-log", "浮动面板崩溃诊断", "Floating panel crash diagnostics")] {
            c.add("Data & about", id, zh, en, Kind::Action, Value::Null).enabled = !self.busy;
        }
        c.add("Data & about", "companion-version", "浮动面板组件版本", "Floating panel component version", Kind::Info, json!(updates::DISPLAY_VERSION));
        Response { rows: c.rows, status: self.status.clone(), busy: self.busy || clipboard_busy, error: None }
    }

    pub(super) fn apply_unified(&mut self, request: &Request, window: &mut Window, cx: &mut Context<Self>) -> Result<(), String> {
        let id = request.id.as_str();
        self.host = super::super::host_settings(cx);
        if id.is_empty() { self.host = super::super::host_settings(cx); return Ok(()); }
        if id == "$recording" {
            let active = request.value.as_bool().unwrap_or(false);
            let generation = cx.try_global::<RecordingLease>().map_or(1, |lease| lease.0 + 1);
            cx.set_global(RecordingLease(generation));
            super::super::set_hotkey_recording(active, cx)?;
            if active {
                // A dead settings process must not leave global keys suspended.
                cx.spawn(async move |_, cx| {
                    cx.background_executor().timer(std::time::Duration::from_secs(30)).await;
                    let _ = cx.update(|cx| {
                        if cx.try_global::<RecordingLease>().is_some_and(|lease| lease.0 == generation) {
                            let _ = super::super::set_hotkey_recording(false, cx);
                        }
                    });
                }).detach();
            }
            return Ok(());
        }
        if id == "$language" {
            let mut host = super::super::host_settings(cx);
            let language = if request.value.as_str() == Some("zh-CN") { Language::ZhHans }
                else if request.value.as_str() == Some("system") { Language::Auto } else { Language::En };
            if host.language != language {
                host.language = language;
                super::super::apply_host_settings(host.clone(), true, cx)?;
            }
            self.host = host;
            return Ok(());
        }
        let catalog = self.unified_snapshot(request.chinese, cx);
        let setting = catalog.rows.iter().find(|setting| setting.id == id).ok_or("Unknown setting")?;
        if !setting.enabled { return Err("This setting is unavailable".into()); }
        self.status = None;
        if id.starts_with("clipboard.") {
            let panel = cx.try_global::<super::super::ClipboardWindow>().and_then(|w| w.1.upgrade()).ok_or("Clipboard unavailable")?;
            panel.update(cx, |panel, cx| match id {
                "clipboard.exclusions" => {
                    let text = request.value.as_str().ok_or("Expected app names")?;
                    let programs = text.split([',', ';', '\n']).map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned).collect();
                    panel.unified_exclusions(programs, cx)
                }
                "clipboard.win_v" => { panel.configure_win_v(if request.value.as_bool() == Some(true) { crate::win_v::Action::Enable } else { crate::win_v::Action::Disable }, cx); Ok(()) }
                "clipboard.system_history" => { panel.configure_win_v(crate::win_v::Action::SystemHistory(request.value.as_bool().ok_or("Expected a switch")?), cx); Ok(()) }
                _ => Err("Unknown clipboard setting".into()),
            })?;
        } else if let Some(field) = id.strip_prefix("draft.") {
            let input = match field {
                "engine_name" => &self.engine_name, "engine_keyword" => &self.engine_keyword, "engine_url" => &self.engine_url,
                "ql_name" => &self.ql_name, "ql_keyword" => &self.ql_keyword, "ql_target" => &self.ql_target,
                "sync_server" => &self.sync_server, "sync_device" => &self.sync_device, "sync_code" => &self.sync_code,
                _ => return Err("Unknown input".into()),
            };
            let value = request.value.as_str().ok_or("Expected text")?.to_owned();
            input.update(cx, |input, cx| input.set_value(value, window, cx));
        } else if let Some(path) = id.strip_prefix("host.") {
            let mut preferences = super::super::host_settings(cx);
            if matches!(path, "theme" | "accent_color") && preferences.follow_island {
                // Detach without losing the other currently displayed value.
                let (mode, accent) = super::super::perch::effective_appearance(&preferences, cx);
                preferences.theme = mode;
                preferences.accent_color = accent;
                preferences.follow_island = false;
            }
            if path == "window_opacity" && !request.value.as_u64().is_some_and(|v| (35..=100).contains(&v)) {
                return Err(tr("不透明度超出范围", "Opacity is out of range").into());
            }
            let mut host = serde_json::to_value(preferences).map_err(|e| e.to_string())?;
            let pointer = format!("/{}", path.replace('.', "/"));
            let current = host.pointer_mut(&pointer).ok_or("Unknown setting")?;
            *current = if path == "large_files_directory" && request.value.as_str() == Some("") { Value::Null } else { request.value.clone() };
            let next: HostSettings = serde_json::from_value(host).map_err(|e| e.to_string())?;
            if path == "large_files_directory" {
                if let Some(path) = &next.large_files_directory { if !path.as_os_str().is_empty() { HostSettings::validate_large_files_dir(path).map_err(|e| e.to_string())?; } }
            }
            super::super::apply_host_settings(next.clone(), true, cx)?;
            self.host = next;
        } else if let Some(path) = id.strip_prefix("launcher.") {
            let mut state = serde_json::to_value(&self.launcher.read(cx).state).map_err(|e| e.to_string())?;
            let current = state.get_mut(path).ok_or("Unknown launcher setting")?;
            *current = typed_value(&request.value, current)?;
            let next: LauncherState = serde_json::from_value(state).map_err(|e| e.to_string())?;
            if !(420.0..=1200.0).contains(&next.width) || !(3..=16).contains(&next.max_rows) { return Err("Width must be 420–1200 and rows 3–16".into()); }
            self.change_launcher(cx, |state| *state = next);
        } else if let Some(field) = id.strip_prefix("hotkey.") {
            let spec = parse_hotkey(&request.value)?;
            let mut host = super::super::host_settings(cx);
            let mut value = serde_json::to_value(&host.hotkeys).map_err(|e| e.to_string())?;
            let previous: HotkeySpec = serde_json::from_value(value[field].clone()).map_err(|e| e.to_string())?;
            value[field] = json!(spec);
            let next: HotkeysConfig = serde_json::from_value(value).map_err(|e| e.to_string())?;
            next.validate(self.launcher.read(cx).state.app_hotkeys.iter().map(|entry| entry.spec)).map_err(str::to_owned)?;
            if spec != previous && !spec.is_disabled() { probe_hotkey(spec)?; }
            host.hotkeys = next;
            let old = self.host.clone();
            if let Err(error) = super::super::apply_host_settings(host.clone(), true, cx) {
                let _ = super::super::apply_host_settings(old, true, cx);
                return Err(error);
            }
            self.host = host;
        } else if let Some(app_id) = id.strip_prefix("app-hotkey:") {
            let spec = parse_hotkey(&request.value)?;
            let bindings = &self.launcher.read(cx).state.app_hotkeys;
            if !spec.is_disabled() && bindings.iter().any(|b| b.app_id != app_id && b.spec == spec) { return Err("This shortcut is already assigned".into()); }
            self.host.hotkeys.validate(bindings.iter().filter(|b| b.app_id != app_id).map(|b| b.spec).chain((!spec.is_disabled()).then_some(spec))).map_err(str::to_owned)?;
            if !spec.is_disabled() {
                let same = bindings.iter().any(|b| b.app_id == app_id && b.spec == spec);
                if !same { probe_hotkey(spec)?; }
            }
            self.change_launcher(cx, |state| {
                if let Some(b) = state.app_hotkeys.iter_mut().find(|b| b.app_id == app_id) { b.spec = spec; }
            });
            super::super::reload_app_hotkeys(cx);
        } else if let Some(scope) = id.strip_prefix("backup.") {
            let checked = request.value.as_bool().ok_or("Expected a switch")?;
            match scope {
                "settings" => self.backup_scope.settings = checked, "launcher" => self.backup_scope.launcher = checked,
                "clipboard" => self.backup_scope.clipboard = checked, "notes" => self.backup_scope.notes = checked,
                "screenshots_ocr" => self.backup_scope.screenshots_ocr = checked, "ai_config" => self.backup_scope.ai_config = checked,
                "desktop_cards" => self.backup_scope.desktop_cards = checked, _ => return Err("Unknown backup scope".into()),
            }
        } else if let Some(keyword) = id.strip_prefix("remove-engine:") {
            self.change_launcher(cx, |state| {
                state.search_engines.retain(|engine| engine.keyword != keyword);
                if state.default_search_engine.as_deref() == Some(keyword) { state.default_search_engine = None; }
            });
        } else if let Some(link_id) = id.strip_prefix("remove-link:") {
            self.change_launcher(cx, |state| state.quick_links.retain(|link| link.id != link_id));
        } else if let Some(decision) = id.strip_prefix("conflict:") {
            let (index, choice) = decision.split_once(':').ok_or("Invalid conflict")?;
            let conflict = self.note_conflicts.get(index.parse::<usize>().map_err(|e| e.to_string())?).ok_or("Conflict no longer exists")?.clone();
            let choice = match choice { "local" => crate::notes::ConflictChoice::Local, "remote" => crate::notes::ConflictChoice::Remote, "both" => crate::notes::ConflictChoice::Both, _ => return Err("Invalid decision".into()) };
            self.review_conflicts(Some((conflict, choice)), window, cx);
        } else {
            match id {
                "add-engine" => self.add_search_engine(window, cx),
                "add-link" => {
                    let name = self.ql_name.read(cx).value().trim().to_owned();
                    let keyword = self.ql_keyword.read(cx).value().trim().to_owned();
                    let target = self.ql_target.read(cx).value().trim().to_owned();
                    if name.is_empty() || target.is_empty() { return Err("Enter a name and target".into()); }
                    self.change_launcher(cx, |state| state.quick_links.push(QuickLink { id: uuid::Uuid::new_v4().to_string(), name, keyword, kind: if target.starts_with("http") { QuickLinkKind::Url } else { QuickLinkKind::Executable }, target, args: String::new() }));
                    for input in [&self.ql_name, &self.ql_keyword, &self.ql_target] { input.update(cx, |input, cx| input.set_value("", window, cx)); }
                }
                "clear-web-history" => self.change_launcher(cx, |state| state.web_search_history.clear()),
                "unhide-apps" => self.change_launcher(cx, |state| state.hidden.clear()),
                "pair" => self.pair_sync(window, cx), "sync" => self.run_sync(window, cx),
                "conflicts" => self.review_conflicts(None, window, cx),
                "revoke" => self.unified_revoke(window, cx),
                "export" => self.export_backup(window, cx), "import" => self.import_backup(window, cx),
                "crash-log" => {
                    let dir = crate::storage::data_directory().map_err(|e| e.to_string())?;
                    let log = platform::host::crash_log_path(&dir);
                    if log.exists() { platform::host::reveal_in_explorer(&log).map_err(|e| e.to_string())?; }
                    else { self.status = Some(if request.chinese { "暂无崩溃日志" } else { "No crash logs recorded" }.into()); }
                }
                _ => return Err("Unknown setting action".into()),
            }
        }
        cx.notify();
        Ok(())
    }

    fn unified_revoke(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(creds) = self.sync_creds.clone() else { return };
        self.busy = true;
        let job = cx.background_spawn(async move {
            sync::revoke_current_device(&crate::storage::data_directory()?, &creds).await
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |view, cx| {
                view.busy = false;
                match result {
                    Ok(remote_error) => { view.sync_creds = None; view.note_conflicts.clear(); view.status = Some(remote_error.unwrap_or_else(|| tr("已撤销设备", "Device revoked").into())); }
                    Err(error) => view.status = Some(error.to_string()),
                }
                cx.notify();
            });
        }).detach();
    }
}

fn typed_value(value: &Value, current: &Value) -> Result<Value, String> {
    if current.is_number() && value.is_string() {
        serde_json::from_str(value.as_str().unwrap()).map_err(|_| "Enter a number".into())
    } else { Ok(value.clone()) }
}

fn parse_hotkey(value: &Value) -> Result<HotkeySpec, String> {
    HotkeySpec::parse(value.as_str().ok_or("Expected a shortcut")?).ok_or_else(|| "Invalid shortcut".into())
}

fn probe_hotkey(spec: HotkeySpec) -> Result<(), String> {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, MOD_NOREPEAT};
    unsafe {
        if RegisterHotKey(std::ptr::null_mut(), 0x6fff, spec.modifiers | MOD_NOREPEAT, spec.vk) == 0 {
            return Err(tr("这个快捷键被其他应用占用", "This shortcut is taken by another app").into());
        }
        UnregisterHotKey(std::ptr::null_mut(), 0x6fff);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{typed_value, parse_hotkey};
    use serde_json::json;
    use core::prelude::v1::test;

    #[test]
    fn numeric_editing_preserves_types_and_rejects_invalid_input() {
        assert_eq!(typed_value(&json!("720"), &json!(592.0)).unwrap(), json!(720));
        assert_eq!(typed_value(&json!("path"), &json!("old path")).unwrap(), json!("path"));
        assert!(typed_value(&json!("many"), &json!(8)).is_err());
    }

    #[test]
    fn shortcut_requests_support_disabled_and_recorded_keys() {
        assert!(parse_hotkey(&json!("off")).unwrap().is_disabled());
        assert!(parse_hotkey(&json!("Ctrl+Alt+Shift+F12")).is_ok());
        assert!(parse_hotkey(&json!("Ctrl+Print Screen")).is_ok());
        assert!(parse_hotkey(&json!("A")).is_err());
    }
}
