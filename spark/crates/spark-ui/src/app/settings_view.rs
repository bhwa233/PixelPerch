mod center;
pub(super) mod unified;
use super::{Mode, WindowHost};
use crate::{
    data_transfer::{self, TransferScope},
    i18n::{Language, tr},
    launcher::{
        LauncherState,
        state::{
            AUTO_ATTACH_SECONDS, IconStyle, KeepInput, QuickLink, QuickLinkKind, SearchEngine,
        },
    },
    platform,
    settings::{HostSettings, HotkeySpec, HotkeysConfig, ModuleId, ThemeMode},
    sync, updates,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable, Selectable};
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable,
    alert::Alert,
    button::{Button, ButtonGroup, ButtonVariants},
    checkbox::Checkbox,
    input::{Input, InputState},
    menu::{DropdownMenu, PopupMenuItem},
    switch::Switch,
    tab::{Tab as KitTab, TabBar},
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::path::PathBuf;

struct SettingsHost(AnyWindowHandle, WeakEntity<SettingsView>);
impl Global for SettingsHost {}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    General,
    Capabilities,
    Launcher,
    WordsHotkeys,
    CloudSync,
    DataBackup,
    UpdatesAbout,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HotkeyField {
    Launcher,
    Clipboard,
    Notes,
    Screenshots,
    ScreenshotHistory,
    DesktopCards,
}

impl HotkeyField {
    fn supports_double_tap(self) -> bool {
        let _ = self;
        false
    }

    fn required(self, hotkeys: &mut HotkeysConfig) -> Option<&mut HotkeySpec> {
        Some(match self {
            Self::Launcher => &mut hotkeys.launcher,
            Self::Clipboard => &mut hotkeys.clipboard,
            Self::Notes => &mut hotkeys.notes,
            Self::Screenshots => &mut hotkeys.screenshots,
            Self::ScreenshotHistory => &mut hotkeys.screenshot_history,
            Self::DesktopCards => &mut hotkeys.desktop_cards,
        })
    }
}

impl Tab {
    const ALL: [Self; 7] = [
        Self::General,
        Self::Capabilities,
        Self::Launcher,
        Self::WordsHotkeys,
        Self::CloudSync,
        Self::DataBackup,
        Self::UpdatesAbout,
    ];

    fn icon(self) -> IconName {
        match self {
            Self::General => IconName::Settings,
            Self::Capabilities => IconName::LayoutDashboard,
            Self::Launcher => IconName::Search,
            Self::WordsHotkeys => IconName::Keyboard,
            Self::CloudSync => IconName::Globe,
            Self::DataBackup => IconName::FolderOpen,
            Self::UpdatesAbout => IconName::Info,
        }
    }

    fn description(self) -> &'static str {
        match self {
            Self::General => tr(
                "语言、主题、强调色与常规行为",
                "Language, theme, accent color, and startup",
            ),
            Self::Capabilities => tr(
                "选择要启用的内置功能",
                "Choose which built-in features to enable",
            ),
            Self::Launcher => tr(
                "外观尺寸、输入保留策略、快捷链接与搜索引擎",
                "Dimensions, input policy, quick links, and search engines",
            ),
            Self::WordsHotkeys => tr(
                "全局快捷键与模块详细设置",
                "Global hotkeys and module settings",
            ),
            Self::CloudSync => tr(
                "端到端加密同步与设备配对",
                "End-to-end encrypted sync and device pairing",
            ),
            Self::DataBackup => tr(
                "数据目录、备份导出与归档恢复",
                "Data directory, backup export, and archive restore",
            ),
            Self::UpdatesAbout => tr(
                "检查更新、版本信息与许可说明",
                "Check for updates, version info, and notices",
            ),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::General => tr("通用与外观", "General & Appearance"),
            Self::Capabilities => tr("能力", "Capabilities"),
            Self::Launcher => tr("启动器", "Launcher"),
            Self::WordsHotkeys => tr("热键与模块", "Hotkeys & Modules"),
            Self::CloudSync => tr("云同步", "Cloud Sync"),
            Self::DataBackup => tr("数据与备份", "Data & Backup"),
            Self::UpdatesAbout => tr("更新与关于", "Updates & About"),
        }
    }
}

pub(crate) fn open(cx: &mut App) {
    open_with_tab(None, false, cx);
}

pub(crate) fn open_sync(cx: &mut App) {
    open_with_tab(Some(Tab::CloudSync), false, cx);
}

pub(crate) fn open_translation_settings(cx: &mut App) {
    open_with_tab(None, true, cx);
}

fn open_with_tab(tab: Option<Tab>, translation: bool, cx: &mut App) {
    cx.defer(move |cx| {
        let (handle, view) = match ensure_settings_window(cx) {
            Ok(pair) => pair,
            Err(error) => {
                platform::startup_error(error, cx).detach();
                return;
            }
        };
        let _ = handle.update(cx, |_, window, cx| {
            let _ = view.update(cx, |v, cx| {
                if let Some(tab) = tab {
                    v.tab = tab;
                }
                v.refresh(cx);
                v.open_center(tab, translation, window, cx);
            });
            WindowHost::show(window, cx);
        });
    });
}

/// An IPC snapshot can precede the first visible open. Both paths must get the
/// same activatable settings window, including its material and close behavior.
fn ensure_settings_window(
    cx: &mut App,
) -> Result<(AnyWindowHandle, WeakEntity<SettingsView>), String> {
    if let Some(SettingsHost(handle, view)) = cx.try_global::<SettingsHost>()
        && view.upgrade().is_some()
    {
        return Ok((*handle, view.clone()));
    }
    let display = platform::host::cursor_monitor()
        .and_then(|monitor| {
            cx.displays()
                .into_iter()
                .find(|display| display.id() == monitor.display)
        })
        .or_else(|| cx.primary_display());
    let preferred = size(px(990.), px(680.));
    let bounds = display.as_ref().map_or_else(
        || Bounds::centered(None, preferred, cx),
        |display| {
            let work = display.visible_bounds();
            // Pane opens Settings above center on the pointer's display.
            let edge = px(8.);
            let origin = point(
                work.left() + ((work.size.width - preferred.width) / 2.).max(edge),
                work.top() + ((work.size.height - preferred.height) / 4.).max(edge),
            );
            let size = size(
                preferred.width.min((work.size.width - edge * 2.).max(px(760.))),
                preferred.height.min((work.size.height - edge * 2.).max(px(520.))),
            );
            Bounds::new(origin, size)
        },
    );
    let options = WindowOptions {
        display_id: display.map(|display| display.id()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        // Use the same minimum tracking size as the original Settings window.
        window_min_size: Some(size(px(760.), px(520.))),
        kind: WindowKind::Normal,
        is_resizable: true,
        is_minimizable: true,
        titlebar: None,
        show: false,
        window_background: WindowBackgroundAppearance::MicaBackdrop,
        ..Default::default()
    };
    let (handle, view) = WindowHost::open_perch(options, Mode::Activate, cx, |window, cx| {
        window.set_window_title(tr("PixelPerch 设置", "PixelPerch Settings"));
        let view = cx.new(|cx| SettingsView::new(window, cx));
        let closing = view.downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let _ = closing.update(cx, |view, cx| view.hide(window, cx));
            false
        });
        view
    })?;
    let weak = view.downgrade();
    cx.set_global(SettingsHost(handle, weak.clone()));
    Ok((handle, weak))
}

pub(crate) fn mark_quit_aborted(message: String, cx: &mut App) {
    if let Some(SettingsHost(handle, view)) = cx.try_global::<SettingsHost>() {
        let (handle, view) = (*handle, view.clone());
        let _ = handle.update(cx, |_, _, cx| {
            view.update(cx, |view, cx| {
                view.status = Some(message);
                cx.notify();
            })
        });
    }
}

pub(super) fn show_backup_status(message: String, cx: &mut App) {
    open(cx);
    cx.defer(move |cx| {
        if let Some(SettingsHost(handle, view)) = cx.try_global::<SettingsHost>() {
            let (handle, view) = (*handle, view.clone());
            let _ = handle.update(cx, |_, _, cx| {
                view.update(cx, |view, cx| {
                    view.tab = Tab::DataBackup;
                    view.status = Some(message);
                    cx.notify();
                })
            });
        }
    });
}

struct SettingsView {
    center: center::Center,
    tab: Tab,
    host: HostSettings,
    launcher: Entity<crate::ui::Apps>,
    _launcher_changes: Subscription,
    sync_creds: Option<sync::StoredCredentials>,
    sync_read_error: Option<String>,
    note_conflicts: Vec<crate::notes::NoteConflict>,
    sync_server: Entity<InputState>,
    sync_code: Entity<InputState>,
    sync_device: Entity<InputState>,
    ql_name: Entity<InputState>,
    ql_keyword: Entity<InputState>,
    ql_target: Entity<InputState>,
    engine_name: Entity<InputState>,
    engine_keyword: Entity<InputState>,
    engine_url: Entity<InputState>,
    adding_engine: bool,
    launcher_width: Entity<InputState>,
    launcher_max_rows: Entity<InputState>,
    hk_launcher: Entity<InputState>,
    hk_clipboard: Entity<InputState>,
    hk_notes: Entity<InputState>,
    hk_words: Entity<InputState>,
    hk_screenshots: Entity<InputState>,
    hk_screenshot_history: Entity<InputState>,
    hk_desktop_cards: Entity<InputState>,
    hotkey_recorder: Option<platform::hotkey_recorder::Recorder>,
    recording_hotkey: Option<HotkeyField>,
    large_files_input: Entity<InputState>,
    mirror_input: Entity<InputState>,
    backup_scope: TransferScope,
    busy: bool,
    status: Option<String>,
    update_info: Option<updates::ReleaseInfo>,
}

impl SettingsView {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut host = super::host_settings(cx);
        if let Ok(enabled) = platform::host::autostart_enabled() {
            host.start_with_windows = enabled;
        }
        let launcher = super::launcher_catalog(cx)
            .expect("launcher is initialized before settings")
            .read(cx)
            .model();
        let width = launcher.read(cx).state.width;
        let max_rows = launcher.read(cx).state.max_rows;
        let (sync_creds, sync_read_error) = match crate::storage::data_directory()
            .map_err(Into::into)
            .and_then(|dir| sync::StoredCredentials::read(&dir))
        {
            Ok(creds) => (creds, None),
            Err(error) => (None, Some(error.to_string())),
        };

        let sync_server = cx.new(|cx| {
            let mut input = InputState::new(window, cx)
                .placeholder(crate::i18n::tr("配对网站地址", "Pairing site address"));
            let site = sync_creds
                .as_ref()
                .map_or(sync::DEFAULT_SITE, |c| &c.site_url);
            input.set_value(site.to_owned(), window, cx);
            input
        });
        let sync_code = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(crate::i18n::tr("6 位配对码", "6-digit pairing code"))
        });
        let sync_device = cx.new(|cx| {
            let mut input =
                InputState::new(window, cx).placeholder(crate::i18n::tr("设备名称", "Device name"));
            let default_name =
                std::env::var("COMPUTERNAME").unwrap_or_else(|_| "Windows-PC".to_owned());
            input.set_value(default_name, window, cx);
            input
        });
        let ql_name = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::i18n::tr("快捷链接名称", "Quick link name"))
        });
        let ql_keyword = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::tr("关键词", "Keyword"))
        });
        let ql_target = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::tr(
                "https://.../{query} 或路径",
                "https://.../{query} or path",
            ))
        });
        let engine_name =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("引擎名称", "Engine name")));
        let engine_keyword =
            cx.new(|cx| InputState::new(window, cx).placeholder(tr("关键字", "Keyword")));
        let engine_url = cx.new(|cx| InputState::new(window, cx).placeholder("https://…/{query}"));
        let launcher_width = cx.new(|cx| {
            let mut input = InputState::new(window, cx)
                .placeholder(crate::i18n::tr("宽度（像素）", "Width (px)"));
            input.set_value(width.to_string(), window, cx);
            input
        });
        let launcher_max_rows = cx.new(|cx| {
            let mut input =
                InputState::new(window, cx).placeholder(crate::i18n::tr("最大行数", "Max rows"));
            input.set_value(max_rows.to_string(), window, cx);
            input
        });
        let mk_hk =
            |spec: crate::settings::HotkeySpec, window: &mut Window, cx: &mut Context<Self>| {
                cx.new(|cx| {
                    let mut input = InputState::new(window, cx).placeholder("Ctrl+Alt+Key");
                    input.set_value(spec.format(), window, cx);
                    input
                })
            };
        let hk_launcher = mk_hk(host.hotkeys.launcher, window, cx);
        let hk_clipboard = mk_hk(host.hotkeys.clipboard, window, cx);
        let hk_notes = mk_hk(host.hotkeys.notes, window, cx);
        let hk_words = cx.new(|cx| {
            let mut input =
                InputState::new(window, cx).placeholder(crate::i18n::tr("未绑定", "Unbound"));
            if let Some(spec) = host.hotkeys.words {
                input.set_value(spec.format(), window, cx);
            }
            input
        });
        let hk_screenshots = mk_hk(host.hotkeys.screenshots, window, cx);
        let hk_screenshot_history = mk_hk(host.hotkeys.screenshot_history, window, cx);
        let hk_desktop_cards = mk_hk(host.hotkeys.desktop_cards, window, cx);
        let large_files_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(crate::i18n::tr(
                "可选的大文件自定义目录",
                "Optional custom directory for large files",
            ));
            if let Some(p) = &host.large_files_directory {
                input.set_value(p.to_string_lossy().into_owned(), window, cx);
            }
            input
        });
        let mirror_input = cx.new(|cx| {
            let mut input = InputState::new(window, cx).placeholder(crate::i18n::tr(
                "可选的更新镜像 API 地址",
                "Optional update mirror API URL",
            ));
            if !host.update.mirror_url.is_empty() {
                input.set_value(host.update.mirror_url.clone(), window, cx);
            }
            input
        });

        Self {
            center: center::Center::new(window,cx),
            tab: Tab::General,
            host,
            _launcher_changes: cx.observe(&launcher, |_, _, cx| cx.notify()),
            launcher,
            sync_creds,
            sync_read_error,
            note_conflicts: Vec::new(),
            sync_server,
            sync_code,
            sync_device,
            ql_name,
            ql_keyword,
            ql_target,
            engine_name,
            engine_keyword,
            engine_url,
            adding_engine: false,
            launcher_width,
            launcher_max_rows,
            hk_launcher,
            hk_clipboard,
            hk_notes,
            hk_words,
            hk_screenshots,
            hk_screenshot_history,
            hk_desktop_cards,
            hotkey_recorder: None,
            recording_hotkey: None,
            large_files_input,
            mirror_input,
            backup_scope: TransferScope {
                plugins: false,
                ..TransferScope::all()
            },
            busy: false,
            status: None,
            update_info: super::pending_update(cx),
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        self.host = super::host_settings(cx);
        if self.update_info.is_none() {
            self.update_info = super::pending_update(cx);
        }
        self.note_conflicts.clear();
        (self.sync_creds, self.sync_read_error) = match crate::storage::data_directory()
            .map_err(Into::into)
            .and_then(|dir| sync::StoredCredentials::read(&dir))
        {
            Ok(creds) => (creds, None),
            Err(error) => (None, Some(error.to_string())),
        };
        cx.notify();
    }

    fn hotkey_input(&self, field: HotkeyField) -> &Entity<InputState> {
        match field {
            HotkeyField::Launcher => &self.hk_launcher,
            HotkeyField::Clipboard => &self.hk_clipboard,
            HotkeyField::Notes => &self.hk_notes,
            HotkeyField::Screenshots => &self.hk_screenshots,
            HotkeyField::ScreenshotHistory => &self.hk_screenshot_history,
            HotkeyField::DesktopCards => &self.hk_desktop_cards,
        }
    }

    fn record_hotkey(&mut self, field: HotkeyField, window: &mut Window, cx: &mut Context<Self>) {
        use platform::hotkey_recorder::Recorder;
        if self.hotkey_recorder.is_none() {
            match Recorder::listen(window) {
                Ok((recorder, events)) => {
                    self.hotkey_recorder = Some(recorder);
                    cx.spawn_in(window, async move |view, cx| {
                        while let Ok((generation, event)) = events.recv().await {
                            let _ = cx.update(|window, cx| {
                                let _ = view.update(cx, |view, cx| {
                                    if view
                                        .hotkey_recorder
                                        .as_ref()
                                        .is_some_and(|recorder| recorder.is_current(generation))
                                    {
                                        view.handle_recorded_hotkey(event, window, cx);
                                    }
                                });
                            });
                        }
                    })
                    .detach();
                }
                Err(error) => {
                    self.status = Some(error.to_string());
                    cx.notify();
                    return;
                }
            }
        }
        if let Some(recorder) = &self.hotkey_recorder {
            let _ = super::set_hotkey_recording(true, cx);
            recorder.start(field.supports_double_tap());
            self.recording_hotkey = Some(field);
            self.status = Some(
                if field.supports_double_tap() {
                    tr(
                        "按组合键或双击修饰键，按 Esc 取消",
                        "Press a shortcut or double-tap a modifier. Esc cancels.",
                    )
                } else {
                    tr("按组合键，按 Esc 取消", "Press a shortcut. Esc cancels.")
                }
                .into(),
            );
            cx.notify();
        }
    }

    fn stop_hotkey_recording(&mut self, cx: &mut Context<Self>) {
        self.center.recording = None;
        if self.recording_hotkey.take().is_some() {
            if let Some(recorder) = &self.hotkey_recorder {
                recorder.stop();
            }
            self.status = super::set_hotkey_recording(false, cx).err();
            cx.notify();
        }
    }

    fn hide(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.center.active = false;
        self.sync_code.update(cx,|input,cx|input.set_value("",window,cx));
        self.stop_hotkey_recording(cx);
        WindowHost::hide(window, cx, true);
    }

    fn handle_recorded_hotkey(
        &mut self,
        event: platform::hotkey_recorder::Event,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use platform::hotkey_recorder::Event;

        let Some(field) = self.recording_hotkey else {
            return;
        };
        let spec = match event {
            Event::Cancelled => {
                self.stop_hotkey_recording(cx);
                return;
            }
            Event::ModifierRequired => {
                self.status =
                    Some(tr("组合键需要修饰键", "Include a modifier in the shortcut").into());
                cx.notify();
                return;
            }
            Event::Recorded(spec) => spec,
        };
        if let Some(id) = self.center.recording.take() {
            self.stop_hotkey_recording(cx);
            self.change_center(id, serde_json::json!(spec.format()), window, cx);
            return;
        }
        let mut hotkeys = self.host.hotkeys.clone();
        if let Some(current) = field.required(&mut hotkeys) {
            *current = spec;
        } else {
            hotkeys.words = Some(spec);
        }
        if let Err(message) = hotkeys.validate(
            self.launcher
                .read(cx)
                .state
                .app_hotkeys
                .iter()
                .map(|entry| entry.spec),
        ) {
            self.status = Some(message.into());
            cx.notify();
            return;
        }
        self.host.hotkeys = hotkeys;
        self.hotkey_input(field)
            .update(cx, |input, cx| input.set_value(spec.format(), window, cx));
        self.stop_hotkey_recording(cx);
        self.save_host(cx);
    }

    fn save_host(&mut self, cx: &mut Context<Self>) {
        match super::apply_host_settings(self.host.clone(), true, cx) {
            Ok(()) => self.status = Some(tr("已保存设置", "Settings saved").to_owned()),
            Err(error) => self.status = Some(error),
        }
        cx.notify();
    }

    fn change_launcher(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut LauncherState)) {
        self.launcher
            .update(cx, |model, cx| model.update_settings(change, cx));
        self.status = Some(tr("启动器设置已应用", "Launcher settings applied").to_owned());
        cx.notify();
    }

    fn add_search_engine(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.engine_name.read(cx).value().trim().to_owned();
        let keyword = self.engine_keyword.read(cx).value().trim().to_owned();
        let url_template = self.engine_url.read(cx).value().trim().to_owned();
        let error = if name.is_empty() || keyword.is_empty() || url_template.is_empty() {
            Some(tr(
                "请填写名称、关键字和网址",
                "Enter a name, keyword, and URL",
            ))
        } else if keyword.chars().any(char::is_whitespace) {
            Some(tr(
                "关键字不能含空白",
                "The keyword cannot contain whitespace",
            ))
        } else if self
            .launcher
            .read(cx)
            .state
            .search_engines
            .iter()
            .any(|engine| engine.matches_keyword(&keyword))
        {
            Some(tr("此关键字已被使用", "This keyword is already in use"))
        } else if !url_template.contains("{query}")
            || !url::Url::parse(&url_template.replace("{query}", "test"))
                .is_ok_and(|url| matches!(url.scheme(), "http" | "https"))
        {
            Some(tr(
                "请输入包含 {query} 的 HTTP 或 HTTPS 网址",
                "Enter an HTTP or HTTPS URL containing {query}",
            ))
        } else {
            None
        };
        if let Some(error) = error {
            self.status = Some(error.to_owned());
            cx.notify();
            return;
        }
        self.change_launcher(cx, |state| {
            state.search_engines.push(SearchEngine {
                name,
                keyword,
                url_template,
            })
        });
        self.adding_engine = false;
        for input in [&self.engine_name, &self.engine_keyword, &self.engine_url] {
            input.update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    fn web_search_settings(&self, cx: &mut Context<Self>) -> Div {
        let state = &self.launcher.read(cx).state;
        let default = state.selected_web_engine();
        let engines = &state.search_engines;
        div()
            .flex()
            .flex_col()
            .gap_2()
            .child(tr("网页搜索", "Web search"))
            .child(
                Checkbox::new("set-web-suggest")
                    .label(tr("显示在线搜索建议", "Show online web search suggestions"))
                    .checked(self.launcher.read(cx).state.web_suggestions)
                    .on_click(cx.listener(|view, checked: &bool, _, cx| {
                        view.change_launcher(cx, |state| state.web_suggestions = *checked);
                    })),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        Checkbox::new("remember-web-search")
                            .label(tr("记住网页搜索", "Remember web searches"))
                            .checked(self.launcher.read(cx).state.remember_web_searches)
                            .on_click(cx.listener(|view, checked: &bool, _, cx| {
                                view.change_launcher(cx, |state| {
                                    state.remember_web_searches = *checked
                                });
                            })),
                    )
                    .child(
                        Button::new("clear-web-search")
                            .label(tr("清空", "Clear"))
                            .accessibility_label(tr("清空网页搜索记录", "Clear web search history"))
                            .disabled(self.launcher.read(cx).state.web_search_history.is_empty())
                            .on_click(cx.listener(|view, _, _, cx| {
                                view.change_launcher(cx, |state| state.web_search_history.clear());
                            })),
                    ),
            )
            .children(engines.iter().enumerate().map(|(index, engine)| {
                let is_default = default == Some(engine);
                let keyword = engine.keyword.clone();
                let removal = keyword.clone();
                let set_default = tr("设为默认", "Set as default");
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(format!("{} · {}", engine.name, engine.keyword))
                            .child(div().text_sm().child(engine.url_template.clone())),
                    )
                    .when(is_default, |row| row.child(tr("默认", "Default")))
                    .when(!is_default, |row| {
                        row.child(
                            Button::new(("default-search-engine", index))
                                .label(set_default)
                                .accessibility_label(format!("{} · {set_default}", engine.name))
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.change_launcher(cx, |state| {
                                        state.default_search_engine = Some(keyword.clone())
                                    });
                                })),
                        )
                    })
                    .child(
                        Button::new(("remove-search-engine", index))
                            .icon(IconName::Close)
                            .ghost()
                            .accessibility_label(format!(
                                "{} · {}",
                                engine.name,
                                tr("删除", "Remove")
                            ))
                            .disabled(is_default)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                view.change_launcher(cx, |state| {
                                    state
                                        .search_engines
                                        .retain(|engine| !engine.matches_keyword(&removal))
                                });
                            })),
                    )
            }))
            .when(!self.adding_engine, |section| {
                section.child(
                    Button::new("add-search-engine")
                        .label(tr("添加搜索引擎", "Add search engine"))
                        .on_click(cx.listener(|view, _, window, cx| {
                            view.adding_engine = true;
                            view.engine_name.read(cx).focus_handle(cx).focus(window, cx);
                            cx.notify();
                        })),
                )
            })
            .when(self.adding_engine, |section| {
                section.child(
                    div()
                        .flex()
                        .gap_2()
                        .items_center()
                        .child(div().w(px(120.)).child(crate::field_style::hover(&self.engine_name, Input::new(&self.engine_name))))
                        .child(div().w(px(90.)).child(crate::field_style::hover(&self.engine_keyword, Input::new(&self.engine_keyword))))
                        .child(div().flex_1().min_w_0().child(crate::field_style::hover(&self.engine_url, Input::new(&self.engine_url))))
                        .child(
                            Button::new("save-search-engine")
                                .label(tr("保存", "Save"))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.add_search_engine(window, cx)
                                })),
                        )
                        .child(
                            Button::new("cancel-search-engine")
                                .label(tr("取消", "Cancel"))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.adding_engine = false;
                                    for input in
                                        [&view.engine_name, &view.engine_keyword, &view.engine_url]
                                    {
                                        input.update(cx, |input, cx| {
                                            input.set_value("", window, cx)
                                        });
                                    }
                                    cx.notify();
                                })),
                        ),
                )
            })
    }

    fn pair_sync(&mut self, window: &Window, cx: &mut Context<Self>) {
        let server = self.sync_server.read(cx).value().trim().to_owned();
        let code = self.sync_code.read(cx).value().trim().to_owned();
        let device = self.sync_device.read(cx).value().trim().to_owned();
        if code.len()!=6 || !code.bytes().all(|c| c.is_ascii_digit()) || device.is_empty() {
            self.status = Some(tr("请输入设备名称和六位数字配对码","Enter a device name and a six-digit pairing code").into());
            cx.notify();
            return;
        }
        self.busy = true;
        self.status = Some(crate::i18n::tr("正在配对设备…", "Pairing device...").to_owned());
        cx.notify();
        let job = cx.background_spawn(async move {
            let dir = crate::storage::data_directory()?;
            sync::pair_device(&dir, &server, &code, &device).await
        });
        cx.spawn_in(window, async move |view, cx| {
            let res = job.await;
            let _ = view.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(creds) => {
                        this.status = Some(crate::i18n::tr_format!(
                            "已配对设备 {}",
                            "Paired device {}",
                            creds.device_name
                        ));
                        this.note_conflicts.clear();
                        this.sync_read_error = None;
                        this.sync_creds = Some(creds);
                    }
                    Err(e) => this.status = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn review_conflicts(
        &mut self,
        decision: Option<(crate::notes::NoteConflict, crate::notes::ConflictChoice)>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(creds) = &self.sync_creds else {
            return;
        };
        let context = creds.context_id();
        self.busy = true;
        self.status = None;
        cx.notify();
        let job = cx.background_spawn(async move {
            sync::review_note_conflicts(&crate::storage::data_directory()?, &context, decision)
                .await
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(items) => {
                        this.note_conflicts = items;
                        if this.note_conflicts.is_empty() {
                            this.status = Some(
                                tr("没有待处理的便签冲突", "No pending note conflicts").into(),
                            );
                        }
                        super::refresh_notes_after_sync(cx);
                    }
                    Err(error) => this.status = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn run_sync(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(creds) = self.sync_creds.clone() else {
            self.status = Some(
                crate::i18n::tr("请先配对设备再同步", "Pair a device before syncing").to_owned(),
            );
            cx.notify();
            return;
        };
        self.busy = true;
        self.status = Some(crate::i18n::tr("正在同步…", "Syncing...").to_owned());
        self.note_conflicts.clear();
        cx.notify();
        let job = cx.background_spawn(async move {
            let dir = crate::storage::data_directory()?;
            sync::sync_once(&dir, &creds).await
        });
        cx.spawn_in(window, async move |view, cx| {
            let res = job.await;
            if res.is_ok() {
                let _ = cx.update(|_, cx| super::refresh_notes_after_sync(cx));
            }
            let _ = view.update(cx, |this, cx| {
                this.busy = false;
                this.status = Some(match res {
                    Ok(report) => {
                        let applied = (|| -> crate::storage::Result<i64> {
                            let dir = crate::storage::data_directory()?;
                            let store = sync::SyncStore::open(&dir)?;
                            let mut latest = HostSettings::read(&dir)?;
                            let path = dir.join("host-settings.json");
                            let pending = match std::fs::read(path) {
                                Ok(bytes) => serde_json::from_slice::<serde_json::Value>(&bytes)?["pending_sync"]
                                    .get(store.context_id()).is_some(),
                                Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                                Err(error) => return Err(error.into()),
                            };
                            if !pending && let Some((Some(payload), _, false)) = store.read_record("setting", "host", "general")? {
                                latest.apply_sync_allowlist(&serde_json::from_str(&payload)?);
                                super::apply_host_settings(latest.clone(), false, cx).map_err(std::io::Error::other)?;
                            }
                            this.host = latest;
                            store.conflict_count()
                        })();
                        let total_conflicts = match applied {
                            Ok(count) => count,
                            Err(error) => return {
                                this.status = Some(error.to_string());
                                cx.notify();
                            },
                        };
                        crate::i18n::tr_format!("同步完成：推送 {} 条记录 / {} 条剪贴板，拉取 {} 条记录，发现 {} 个冲突（已存储 {total_conflicts} 个，游标 {}）", "Synced: pushed {} records / {} clipboard, pulled {} records, {} conflicts ({total_conflicts} stored, cursor {})",
                            report.pushed_records,
                            report.pushed_clipboard,
                            report.pulled_records,
                            report.conflicts,
                            report.cursor
                        )
                    }
                    Err(e) => e.to_string(),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn check_updates(&mut self, window: &Window, cx: &mut Context<Self>) {
        let mirror = self.mirror_input.read(cx).value().trim().to_owned();
        self.host.update.mirror_url = mirror.clone();
        self.save_host(cx);
        self.busy = true;
        self.update_info = None;
        self.status = Some(crate::i18n::tr("正在检查更新…", "Checking for updates...").to_owned());
        cx.notify();
        let job = cx.background_spawn(async move { updates::check_latest(&mirror).await });
        cx.spawn_in(window, async move |view, cx| {
            let res = job.await;
            let _ = view.update(cx, |this, cx| {
                this.busy = false;
                match res {
                    Ok(Some(info)) => {
                        this.status = Some(crate::i18n::tr_format!(
                            "发现新版本：{}",
                            "New version available: {}",
                            info.version
                        ));
                        this.update_info = Some(info);
                    }
                    Ok(None) => {
                        this.status = Some(crate::i18n::tr_format!(
                            "已是最新版本（{}）",
                            "Up to date ({})",
                            updates::DISPLAY_VERSION
                        ));
                    }
                    Err(e) => this.status = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn export_backup(&mut self, window: &Window, cx: &mut Context<Self>) {
        let scope = self.backup_scope;
        let picker = cx.prompt_for_new_path(
            &crate::storage::data_directory().unwrap_or_else(|_| PathBuf::from(".")),
            Some("pane-backup.pane-backup.gz"),
        );
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = async {
                let target = picker.await??;
                let Some(path) = target else {
                    return Ok(None);
                };
                cx.background_spawn(async move {
                    let dir = crate::storage::data_directory()?;
                    data_transfer::export_backup(&dir, &path, scope).map(Some)
                })
                .await
            }
            .await;
            let _ = view.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(Some(sum)) => {
                        this.status = Some(crate::i18n::tr_format!(
                            "已导出 {} 个文件（{} 字节）",
                            "Exported {} file(s) ({} bytes)",
                            sum.files,
                            sum.bytes
                        ));
                    }
                    Ok(None) => {}
                    Err(e) => this.status = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn import_backup(&mut self, window: &Window, cx: &mut Context<Self>) {
        let picker = cx.prompt_for_paths(PathPromptOptions {
            directories: false,
            files: true,
            multiple: false,
            prompt: Some(
                crate::i18n::tr("选择 Pane 备份文件", "Select a Pane backup archive").into(),
            ),
        });
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = async {
                let paths = picker.await??;
                let Some(path) = paths.and_then(|p| p.into_iter().next()) else {
                    return Ok(None);
                };
                cx.background_spawn(async move {
                    let directory = crate::storage::data_directory()?;
                    data_transfer::stage_import(&directory, &path).map(Some)
                })
                .await
            }
            .await;
            let _ = view.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(Some(backup)) => {
                        this.status = Some(match super::request_backup_restore(backup, cx) {
                            Ok(()) => crate::i18n::tr(
                                "正在关闭 spark233 以恢复备份",
                                "Closing spark233 to restore the backup",
                            )
                            .into(),
                            Err(error) => error,
                        });
                    }
                    Ok(None) => {}
                    Err(e) => this.status = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl SettingsView {
    fn standalone(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        crate::i18n::refresh_placeholder!(
            self.sync_server,
            crate::i18n::tr("配对网站地址", "Pairing site address"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.sync_code,
            crate::i18n::tr("6 位配对码", "6-digit pairing code"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.sync_device,
            crate::i18n::tr("设备名称", "Device name"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.ql_name,
            crate::i18n::tr("快捷链接名称", "Quick link name"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.ql_keyword,
            crate::i18n::tr("关键词", "Keyword"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.ql_target,
            crate::i18n::tr("https://.../{query} 或路径", "https://.../{query} or path",),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.engine_name,
            tr("引擎名称", "Engine name"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(self.engine_keyword, tr("关键字", "Keyword"), window, cx);
        crate::i18n::refresh_placeholder!(
            self.launcher_width,
            crate::i18n::tr("宽度（像素）", "Width (px)"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.launcher_max_rows,
            crate::i18n::tr("最大行数", "Max rows"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.hk_words,
            crate::i18n::tr("未绑定", "Unbound"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.large_files_input,
            crate::i18n::tr(
                "可选的大文件自定义目录",
                "Optional custom directory for large files",
            ),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.mirror_input,
            crate::i18n::tr("可选的更新镜像 API 地址", "Optional update mirror API URL",),
            window,
            cx
        );

        let weak = cx.weak_entity();
        div()
            .size_full()
            .flex()
            .flex_col()
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    window.prevent_default();
                    cx.stop_propagation();
                    // GPUI can handle Escape before dispatching it to the native recorder.
                    if view.recording_hotkey.is_some() {
                        view.stop_hotkey_recording(cx);
                    } else {
                        view.hide(window, cx);
                    }
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .bg(cx.theme().background)
                    .flex()
                    .child(
                        div()
                            .id("settings-navigation")
                            .w(px(216.))
                            .flex_shrink_0()
                            .bg(cx.theme().sidebar)
                            .px_3()
                            .py_4()
                            .border_r_1()
                            .border_color(cx.theme().border)
                            .flex()
                            .flex_col()
                            .justify_between()
                            .child(
                                div()
                                    .id("settings-nav-scroll")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .px_2()
                                            .pb_4()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .window_control_area(WindowControlArea::Drag)
                                            .child(
                                                div()
                                                    .size(px(26.))
                                                    .rounded(px(6.))
                                                    .bg(cx.theme().primary)
                                                    .text_color(cx.theme().primary_foreground)
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        Icon::new(IconName::Settings).size(px(15.)),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_col()
                                                    .child(
                                                        div()
                                                            .text_sm()
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .child(tr("设置中心", "Settings")),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_xs()
                                                            .font_family(
                                                                cx.theme().mono_font_family.clone(),
                                                            )
                                                            .text_color(cx.theme().muted_foreground)
                                                            .child("spark233"),
                                                    ),
                                            ),
                                    )
                                    .children(Tab::ALL.into_iter().enumerate().map(|(i, tab)| {
                                        let active = self.tab == tab;
                                        Button::new(("settings-tab", i))
                                            .accessibility_label(tab.label())
                                            .when(active, |b| b.bg(cx.theme().list_active))
                                            .when(!active, |b| b.ghost())
                                            .child(
                                                div()
                                                    .w_full()
                                                    .flex()
                                                    .items_center()
                                                    .gap_2()
                                                    .child(Icon::new(tab.icon()).size(px(15.)))
                                                    .child(tab.label()),
                                            )
                                            .on_click(cx.listener(move |view, _, _, cx| {
                                                view.stop_hotkey_recording(cx);
                                                view.tab = tab;
                                                cx.notify();
                                            }))
                                    })),
                            )
                            .child(
                                div()
                                    .px_2()
                                    .pt_3()
                                    .border_t_1()
                                    .border_color(cx.theme().border)
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(crate::i18n::tr_format!(
                                        "更改会自动保存 · v{}",
                                        "Changes save automatically · v{}",
                                        updates::DISPLAY_VERSION
                                    )),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .h(px(56.))
                                    .flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .bg(cx.theme().title_bar)
                                    .pl_6()
                                    .pr(px(14.))
                                    .border_b_1()
                                    .border_color(cx.theme().border)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_baseline()
                                            .gap_3()
                                            .window_control_area(WindowControlArea::Drag)
                                            .child(
                                                div()
                                                    .id("settings-section-title")
                                                    .role(Role::Heading)
                                                    .aria_label(self.tab.label())
                                                    .text_size(px(18.))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .child(self.tab.label()),
                                            )
                                            .child(
                                                div()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .truncate()
                                                    .child(self.tab.description()),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(super::chrome::window_caption_controls(
                                                "settings-win",
                                                window,
                                                true,
                                            ))
                                            .child(
                                                Button::new("settings-center-close")
                                                    .icon(IconName::X)
                                                    .ghost()
                                                    .small()
                                                    .tooltip(tr("关闭设置（Esc）", "Close settings (Esc)"))
                                                    .accessibility_label(tr("关闭设置", "Close settings"))
                                                    .on_click(cx.listener(|view, _, window, cx| {
                                                        view.hide(window, cx)
                                                    })),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .id("settings-body")
                                    .role(Role::ScrollView)
                                    .flex_1()
                                    .min_h_0()
                                    .px_6()
                                    .py_5()
                                    .overflow_y_scroll()
                                    .flex()
                                    .flex_col()
                                    .gap_4()
                            .when(self.tab == Tab::General, |body| {
                                let stroke = cx.theme().border;
                                let card_bg = cx.theme().group_box;
                                let muted = cx.theme().muted_foreground;
                                let setting_row = |title: &'static str,
                                                   desc: &'static str,
                                                   bordered: bool,
                                                   control: AnyElement| {
                                    div()
                                        .px_4()
                                        .py_3()
                                        .when(bordered, |row| row.border_b_1().border_color(stroke))
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_4()
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.))
                                                .min_w_0()
                                                .child(
                                                    div()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(title),
                                                )
                                                .child(div().text_xs().text_color(muted).child(desc)),
                                        )
                                        .child(control)
                                };
                                body.child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(tr("启动与语言", "Startup & Language")),
                                        )
                                        .child(
                                            div()
                                                .rounded(px(6.))
                                                .border_1()
                                                .border_color(stroke)
                                                .bg(card_bg)
                                                .flex()
                                                .flex_col()
                                                .child(setting_row(
                                                    tr("开机自启动", "Start with Windows"),
                                                    tr(
                                                        "登录 Windows 后在后台静默启动服务",
                                                        "Launch spark233 silently when signing into Windows",
                                                    ),
                                                    true,
                                                    Switch::new("set-autostart")
                                                        .accessibility_label(tr("开机自启动", "Start with Windows"))
                                                        .checked(self.host.start_with_windows)
                                                        .on_click(cx.listener(|v, checked: &bool, _, cx| {
                                                            v.host.start_with_windows = *checked;
                                                            let _ = platform::host::set_autostart(*checked);
                                                            v.save_host(cx);
                                                        }))
                                                        .into_any_element(),
                                                ))
                                                .child(setting_row(
                                                    tr("显示系统托盘图标", "Show tray icon"),
                                                    tr(
                                                        "在 Windows 通知区域常驻快捷入口",
                                                        "Keep a quick-access icon in the notification area",
                                                    ),
                                                    true,
                                                    Switch::new("set-tray")
                                                        .accessibility_label(tr("显示系统托盘图标", "Show tray icon"))
                                                        .checked(self.host.show_tray_icon)
                                                        .on_click(cx.listener(|v, checked: &bool, _, cx| {
                                                            v.host.show_tray_icon = *checked;
                                                            v.save_host(cx);
                                                        }))
                                                        .into_any_element(),
                                                ))
                                                .child(setting_row(
                                                    tr("显示桌面卡片入口", "Desktop cards trigger"),
                                                    tr(
                                                        "在桌面边缘提供卡片工作台入口",
                                                        "Show the desktop edge trigger for card workspace",
                                                    ),
                                                    true,
                                                    Switch::new("set-card-desktop-trigger")
                                                        .accessibility_label(tr("显示桌面卡片入口", "Desktop cards trigger"))
                                                        .checked(self.host.show_card_desktop_trigger)
                                                        .on_click(cx.listener(|v, checked: &bool, _, cx| {
                                                            v.host.show_card_desktop_trigger = *checked;
                                                            v.save_host(cx);
                                                        }))
                                                        .into_any_element(),
                                                ))
                                                .child(setting_row(
                                                    tr("界面语言", "Language"),
                                                    tr(
                                                        "切换主窗口与各功能面板的显示语言",
                                                        "Switch the display language across all windows",
                                                    ),
                                                    true,
                                                    TabBar::new("set-lang")
                                                        .segmented()
                                                        .small()
                                                        .selected_index(
                                                            Language::ALL
                                                                .iter()
                                                                .position(|&l| l == self.host.language)
                                                                .unwrap_or(0),
                                                        )
                                                        .children(
                                                            Language::ALL
                                                                .into_iter()
                                                                .map(|lang| KitTab::new().label(lang.label())),
                                                        )
                                                        .on_click(cx.listener(|v, &idx, _, cx| {
                                                            if let Some(&lang) = Language::ALL.get(idx) {
                                                                v.host.language = lang;
                                                                v.save_host(cx);
                                                            }
                                                        }))
                                                        .into_any_element(),
                                                ))
                                                .child(setting_row(
                                                    tr("外观主题", "Theme"),
                                                    tr(
                                                        "选择深浅色模式或跟随系统外观",
                                                        "Choose dark or light mode, or follow system",
                                                    ),
                                                    false,
                                                    TabBar::new("set-theme")
                                                        .segmented()
                                                        .small()
                                                        .selected_index(
                                                            ThemeMode::ALL
                                                                .iter()
                                                                .position(|&m| m == self.host.theme)
                                                                .unwrap_or(0),
                                                        )
                                                        .children(
                                                            ThemeMode::ALL
                                                                .into_iter()
                                                                .map(|mode| KitTab::new().label(mode.label())),
                                                        )
                                                        .on_click(cx.listener(|v, &idx, _, cx| {
                                                            if let Some(&mode) = ThemeMode::ALL.get(idx) {
                                                                v.host.theme = mode;
                                                                v.save_host(cx);
                                                            }
                                                        }))
                                                        .into_any_element(),
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap_2()
                                        .child(
                                            div()
                                                .text_sm()
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .child(tr("外观", "Appearance")),
                                        )
                                        .child(
                                            div()
                                                .rounded(px(6.))
                                                .border_1()
                                                .border_color(stroke)
                                                .bg(card_bg)
                                                .flex()
                                                .flex_col()
                                                .child(setting_row(
                                                    tr("强调色", "Accent color"),
                                                    tr(
                                                        "用于激活态按钮、高亮边框与选中指示",
                                                        "Used for active buttons, highlights, and selection",
                                                    ),
                                                    true,
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .children(
                                                            [
                                                                ("system", tr("跟随系统", "System"), platform::host::system_accent()),
                                                                ("#fafafa", tr("极简白", "Monochrome"), 0xfafafaffu32),
                                                                ("#34d399", tr("薄荷绿", "Emerald"), 0x34d399ff),
                                                                ("#fbbf24", tr("琥珀黄", "Amber"), 0xfbbf24ff),
                                                                ("#5874c9", tr("雾蓝", "Mist Blue"), 0x5874c9ff),
                                                            ]
                                                            .into_iter()
                                                            .enumerate()
                                                            .map(|(i, (hex, name, swatch))| {
                                                                let active = self
                                                                    .host
                                                                    .accent_color
                                                                    .eq_ignore_ascii_case(hex);
                                                                Button::new(("set-accent", i))
                                                                    .ghost()
                                                                    .xsmall()
                                                                    .tooltip(name)
                                                                    .accessibility_label(name)
                                                                    .child(
                                                                        div()
                                                                            .size(px(18.))
                                                                            .rounded_full()
                                                                            .bg(Hsla::from(rgba(swatch)))
                                                                            .border_2()
                                                                            .border_color(if active {
                                                                                cx.theme().foreground
                                                                            } else {
                                                                                stroke
                                                                            }),
                                                                    )
                                                                    .on_click(cx.listener(
                                                                        move |v, _, _, cx| {
                                                                            v.host.accent_color =
                                                                                hex.to_owned();
                                                                            v.save_host(cx);
                                                                        },
                                                                    ))
                                                            }),
                                                        )
                                                        .into_any_element(),
                                                )),
                                        ),
                                )
                            })
                            .when(self.tab == Tab::Capabilities, |body| {
                                let theme = cx.theme();
                                let (stroke, background, muted, accent) = (
                                    theme.border, theme.group_box, theme.muted_foreground, theme.primary,
                                );
                                body.children(ModuleId::ALL.chunks(2).enumerate().map(|(row, pair)| {
                                    div().flex().gap_4().flex_shrink_0().children(
                                        pair.iter().copied().enumerate().map(|(col, id)| {
                                            let (icon, description) = match id {
                                                ModuleId::Launcher => (IconName::Search, tr("搜索应用、文件和快捷指令", "Find apps, files and commands")),
                                                ModuleId::Clipboard => (IconName::Clipboard, tr("查找并粘贴之前复制的内容", "Find and paste previous clips")),
                                                ModuleId::Notes => (IconName::FilePen, tr("在桌面记录便签并设置提醒", "Keep desktop notes and reminders")),
                                                ModuleId::Screenshots => (IconName::Camera, tr("截取屏幕区域，识别图片文字", "Capture a region and extract text")),
                                            };
                                            div()
                                                .flex_1().min_w_0().flex().flex_col().gap_2().p_4()
                                                .rounded_lg().border_1().border_color(stroke).bg(background)
                                                .child(
                                                    div().flex().items_center().gap_2()
                                                        .child(Icon::new(icon).size(px(18.)).text_color(accent))
                                                        .child(div().flex_1().min_w_0().font_weight(FontWeight::SEMIBOLD).child(id.label()))
                                                        .child(
                                                            Switch::new(("mod-toggle", row * 2 + col))
                                                                .accessibility_label(id.label())
                                                                .checked(self.host.module_enabled(id))
                                                                .on_click(cx.listener(move |v, checked: &bool, _, cx| {
                                                                    v.host.set_module_enabled(id, *checked);
                                                                    v.save_host(cx);
                                                                })),
                                                        ),
                                                )
                                                .child(div().text_sm().text_color(muted).child(description))
                                        }),
                                    )
                                }))
                            })
                            .when(self.tab == Tab::Launcher, |body| {
                                let w_icon = weak.clone();
                                body.child(
                                    div().flex().items_center().justify_between().child(crate::i18n::tr("图标样式", "Icon Style")).child(
                                        Button::new("set-icon-style")
                                            .label(self.launcher.read(cx).state.icon_style.label())
                                            .dropdown_menu(move |menu, _, _| {
                                                IconStyle::ALL.into_iter().fold(menu, |menu, style| {
                                                    let w = w_icon.clone();
                                                    menu.item(PopupMenuItem::new(style.label()).on_click(
                                                        move |_, _, cx| {
                                                            let _ = w.update(cx, |v, cx| {
                                                                v.change_launcher(cx, |state| state.icon_style = style);
                                                            });
                                                        },
                                                    ))
                                                })
                                            }),
                                    ),
                                )
                                .child(
                                    Checkbox::new("set-hide-blur")
                                        .label(crate::i18n::tr("启动器失焦时隐藏", "Hide launcher when focus is lost"))
                                        .checked(self.launcher.read(cx).state.hide_on_blur)
                                        .on_click(cx.listener(|v, checked: &bool, _, cx| {
                                            v.change_launcher(cx, |state| state.hide_on_blur = *checked);
                                        })),
                                )
                                .child(
                                    div().flex().items_center().justify_between().child(crate::i18n::tr("保留启动器输入", "Keep launcher input")).child(
                                        ButtonGroup::new("set-launcher-keep-input")
                                            .children(KeepInput::ALL.into_iter().enumerate().map(|(index, mode)| {
                                                Button::new(("launcher-input-mode", index))
                                                    .label(mode.label())
                                                    .selected(self.launcher.read(cx).state.keep_input == mode)
                                            }))
                                            .on_click(cx.listener(|view, choices: &Vec<usize>, _, cx| {
                                                if let Some(&index) = choices.first() {
                                                    view.change_launcher(cx, |state| state.keep_input = KeepInput::ALL[index]);
                                                }
                                            })),
                                    ),
                                )
                                .child(
                                    div().flex().items_center().justify_between().child(crate::i18n::tr("自动附加最近的剪贴板条目", "Automatically attach recent clipboard entries")).child(
                                        ButtonGroup::new("set-launcher-auto-attach")
                                            .children(AUTO_ATTACH_SECONDS.into_iter().enumerate().map(|(index, seconds)| {
                                                let label = if seconds == 0 { tr("关闭", "Off").to_owned() } else { format!("{seconds} s") };
                                                Button::new(("launcher-auto-attach-seconds", index))
                                                    .label(label)
                                                    .selected(self.launcher.read(cx).state.auto_attach_seconds == seconds)
                                            }))
                                            .on_click(cx.listener(|view, choices: &Vec<usize>, _, cx| {
                                                if let Some(&index) = choices.first() {
                                                    view.change_launcher(cx, |state| state.auto_attach_seconds = AUTO_ATTACH_SECONDS[index]);
                                                }
                                            })),
                                    ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(crate::i18n::tr("宽度", "Width:"))
                                        .child(div().w(px(90.)).child(crate::field_style::hover(&self.launcher_width, Input::new(&self.launcher_width))))
                                        .child(crate::i18n::tr("最大行数", "Max rows:"))
                                        .child(div().w(px(70.)).child(crate::field_style::hover(&self.launcher_max_rows, Input::new(&self.launcher_max_rows))))
                                        .child(Button::new("apply-launcher-size").label(crate::i18n::tr("应用尺寸", "Apply Size")).on_click(
                                            cx.listener(|v, _, _, cx| {
                                                let w = v.launcher_width.read(cx).value().trim().parse::<u32>();
                                                let r = v.launcher_max_rows.read(cx).value().trim().parse::<usize>();
                                                match (w, r) {
                                                    (Ok(width), Ok(rows)) if (420..=1200).contains(&width) && (3..=16).contains(&rows) => {
                                                        v.change_launcher(cx, |state| {
                                                            state.width = width as f32;
                                                            state.max_rows = rows;
                                                        });
                                                    }
                                                    _ => {
                                                        v.status = Some(crate::i18n::tr("宽度必须为 420–1200，行数必须为 3–16", "Width must be 420-1200 and rows 3-16").to_owned());
                                                        cx.notify();
                                                    }
                                                }
                                            }),
                                        )),
                                )
                                .child(crate::i18n::tr_format!("固定应用：{} · 隐藏条目：{} · 别名：{} · 应用快捷键：{}", "Pinned apps: {} · Hidden items: {} · Aliases: {} · App hotkeys: {}",
                                    self.launcher.read(cx).state.pinned.len(),
                                    self.launcher.read(cx).state.hidden.len(),
                                    self.launcher.read(cx).state.aliases.len(),
                                    self.launcher.read(cx).state.app_hotkeys.len()
                                ))
                                .when(!self.launcher.read(cx).state.hidden.is_empty(), |col| {
                                    col.child(
                                        Button::new("unhide-all")
                                            .label(crate::i18n::tr("恢复所有隐藏条目", "Restore all hidden items"))
                                            .on_click(cx.listener(|v, _, _, cx| {
                                                v.change_launcher(cx, |state| state.hidden.clear());
                                            })),
                                    )
                                })
                                .child(self.web_search_settings(cx))
                                .child(crate::i18n::tr("快捷链接", "Quick Links:"))
                                .children(self.launcher.read(cx).state.quick_links.iter().enumerate().map(|(i, ql)| {
                                    let id = ql.id.clone();
                                    div()
                                        .flex()
                                        .justify_between()
                                        .child(format!("[{}] {} -> {}", ql.keyword, ql.name, ql.target))
                                        .child(
                                            Button::new(("del-ql", i))
                                                .icon(IconName::Close)
                                                .ghost()
                                                .tooltip(crate::i18n::tr("移除快捷链接", "Remove quick link"))
                                                .accessibility_label(crate::i18n::tr_format!("移除快捷链接 {}", "Remove quick link {}", ql.name))
                                                .on_click(cx.listener(move |v, _, _, cx| {
                                                    v.change_launcher(cx, |state| state.quick_links.retain(|link| link.id != id));
                                                })),
                                        )
                                }))
                                .child(
                                    div()
                                        .flex()
                                        .gap_1()
                                        .child(div().w(px(120.)).child(crate::field_style::hover(&self.ql_name, Input::new(&self.ql_name))))
                                        .child(div().w(px(90.)).child(crate::field_style::hover(&self.ql_keyword, Input::new(&self.ql_keyword))))
                                        .child(div().flex_1().child(crate::field_style::hover(&self.ql_target, Input::new(&self.ql_target))))
                                        .child(Button::new("add-ql").label(crate::i18n::tr("+ 添加", "+ Add")).on_click(
                                            cx.listener(|v, _, _, cx| {
                                                let name = v.ql_name.read(cx).value().trim().to_owned();
                                                let keyword = v.ql_keyword.read(cx).value().trim().to_owned();
                                                let target = v.ql_target.read(cx).value().trim().to_owned();
                                                if !name.is_empty() && !target.is_empty() {
                                                    v.change_launcher(cx, |state| state.quick_links.push(QuickLink {
                                                        id: uuid::Uuid::new_v4().to_string(),
                                                        name,
                                                        keyword,
                                                        kind: if target.starts_with("http") {
                                                            QuickLinkKind::Url
                                                        } else {
                                                            QuickLinkKind::Executable
                                                        },
                                                        target,
                                                        args: String::new(),
                                                    }));
                                                }
                                            }),
                                        )),
                                )
                            })
                            .when(self.tab == Tab::WordsHotkeys, |body| {
                                let _ = &weak;
                                let hk_cell = |label: &'static str, field: HotkeyField| {
                                    let record = format!("{} {label}", tr("录入", "Record"));
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .gap_1()
                                        .child(div().text_sm().child(label))
                                        .child(
                                            div().w(px(170.)).flex().items_center().gap_1()
                                                .child(div().min_w_0().flex_1().child(crate::field_style::hover(self.hotkey_input(field), Input::new(self.hotkey_input(field)))))
                                                .child(Button::new(("record-hotkey", field as usize))
                                                    .icon(IconName::Keyboard)
                                                    .when(self.recording_hotkey != Some(field), |button| button.ghost())
                                                    .tooltip(record.clone())
                                                    .accessibility_label(record)
                                                    .on_click(cx.listener(move |view, _, window, cx| view.record_hotkey(field, window, cx))))
                                        )
                                };
                                let hk_pair = |a: (&'static str, HotkeyField),
                                               b: (&'static str, HotkeyField)| {
                                    div()
                                        .flex()
                                        .gap_3()
                                        .child(hk_cell(a.0, a.1))
                                        .child(hk_cell(b.0, b.1))
                                };
                                body.child(crate::i18n::tr("全局快捷键（例如 Ctrl+Alt+Shift+L 或 Alt+Space）", "Global Hotkeys (e.g. Ctrl+Alt+Shift+L, Alt+Space):"))
                                    .child(hk_pair(
                                        (crate::i18n::tr("启动器", "Launcher"), HotkeyField::Launcher),
                                        (crate::i18n::tr("剪贴板", "Clipboard"), HotkeyField::Clipboard),
                                    ))
                                    .child(hk_pair(
                                        (crate::i18n::tr("便签", "Notes"), HotkeyField::Notes),
                                        (crate::i18n::tr("桌面卡片", "Desktop Cards"), HotkeyField::DesktopCards),
                                    ))
                                    .child(hk_pair(
                                        (crate::i18n::tr("截图", "Screenshots"), HotkeyField::Screenshots),
                                        (crate::i18n::tr("截图历史", "Screenshot History"), HotkeyField::ScreenshotHistory),
                                    ))
                                    .child(
                                        Button::new("apply-hotkeys")
                                            .label(crate::i18n::tr("应用快捷键", "Apply Hotkeys"))
                                            .on_click(cx.listener(|v, _, _, cx| {
                                                v.stop_hotkey_recording(cx);
                                                use crate::settings::HotkeySpec;
                                                let parse = |f: &Entity<InputState>, name: &str| {
                                                    let raw = f.read(cx).value().trim().to_owned();
                                                    HotkeySpec::parse(&raw).ok_or_else(|| crate::i18n::tr_format!("{name} 快捷键无效：{raw}", "Invalid hotkey for {name}: {raw}"))
                                                };
                                                let parsed = (|| -> Result<_, String> {
                                                    Ok(crate::settings::HotkeysConfig {
                                                        launcher: parse(&v.hk_launcher, crate::i18n::tr("启动器", "Launcher"))?,
                                                        clipboard: parse(&v.hk_clipboard, crate::i18n::tr("剪贴板", "Clipboard"))?,
                                                        notes: parse(&v.hk_notes, crate::i18n::tr("便签", "Notes"))?,
                                                        words: v.host.hotkeys.words,
                                                        screenshots: parse(&v.hk_screenshots, crate::i18n::tr("截图", "Screenshots"))?,
                                                        screenshot_history: parse(&v.hk_screenshot_history, crate::i18n::tr("截图历史", "Screenshot History"))?,
                                                        desktop_cards: parse(&v.hk_desktop_cards, crate::i18n::tr("桌面卡片", "Desktop Cards"))?,
                                                        pause_double_tap_in_fullscreen: v.host.hotkeys.pause_double_tap_in_fullscreen,
                                                    })
                                                })();
                                                match parsed.and_then(|cfg| {
                                                    cfg.validate(v.launcher.read(cx).state.app_hotkeys.iter()
                                                        .map(|entry| entry.spec))
                                                        .map_err(str::to_owned)?;
                                                    Ok(cfg)
                                                }) {
                                                    Ok(cfg) => {
                                                        v.host.hotkeys = cfg;
                                                        v.save_host(cx);
                                                    }
                                                    Err(err) => {
                                                        v.status = Some(err);
                                                        cx.notify();
                                                    }
                                                }
                                            })),
                                    )
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .gap_2()
                                        .child(Button::new("open-cards-cfg").label(crate::i18n::tr("桌面卡片总览", "Desktop Cards Overview")).on_click(|_, _, cx| super::desktop_cards_view::open_overview(cx))),
                                )
                            })
                            .when(self.tab == Tab::CloudSync, |body| {
                                body.child(match &self.sync_creds {
                                    Some(c) => crate::i18n::tr_format!("已配对：{} / {}（空间：{}，密钥：{}）", "Paired: {} on {} (space: {}, key: {})",
                                        c.device_name, c.server_url, c.space, c.key_id
                                    ),
                                    None => match &self.sync_read_error {
                                        Some(error) => crate::i18n::tr_format!("无法读取同步凭据：{error}", "Cannot read sync credentials: {error}"),
                                        None => tr("尚未配对同步服务器", "Not paired with a sync server").to_owned(),
                                    },
                                })
                                .child(crate::field_style::hover(&self.sync_server, Input::new(&self.sync_server)))
                                .child(crate::field_style::hover(&self.sync_device, Input::new(&self.sync_device)))
                                .child(crate::field_style::hover(&self.sync_code, Input::new(&self.sync_code)))
                                .child(
                                    div()
                                        .flex()
                                        .gap_2()
                                        .child(
                                            Button::new("sync-pair")
                                                .label(crate::i18n::tr("配对设备", "Pair Device"))
                                                .disabled(self.busy)
                                                .on_click(cx.listener(|v, _, window, cx| v.pair_sync(window, cx))),
                                        )
                                        .child(
                                            Button::new("sync-now")
                                                .label(crate::i18n::tr("立即同步", "Sync Now"))
                                                .disabled(self.busy || self.sync_creds.is_none())
                                                .on_click(cx.listener(|v, _, window, cx| v.run_sync(window, cx))),
                                        )
                                        .when(self.sync_creds.is_some(), |row| {
                                            row.child(
                                                Button::new("sync-revoke")
                                                    .label(crate::i18n::tr("撤销设备", "Revoke Device"))
                                                    .ghost()
                                                    .disabled(self.busy)
                                                    .on_click(cx.listener(|v, _, window, cx| {
                                                        if let Some(creds) = v.sync_creds.clone() {
                                                            v.busy = true;
                                                            cx.notify();
                                                            let job = cx.background_spawn(async move {
                                                                let dir = crate::storage::data_directory()?;
                                                                sync::revoke_current_device(&dir, &creds).await
                                                            });
                                                            cx.spawn_in(window, async move |view, cx| {
                                                                let res = job.await;
                                                                let _ = view.update(cx, |this, cx| {
                                                                    this.busy = false;
                                                                    match res {
                                                                        Ok(remote_error) => {
                                                                            this.note_conflicts.clear();
                                                                            this.sync_creds = None;
                                                                            this.status = Some(match remote_error {
                                                                                Some(error) => crate::i18n::tr_format!("本地设备已取消配对。服务器撤销失败（{error}），请在 own 中撤销设备。", "Device unpaired locally. Server revocation failed ({error}). Revoke the device in own."),
                                                                                None => crate::i18n::tr("已撤销设备", "Device revoked").to_owned(),
                                                                            });
                                                                        }
                                                                        Err(e) => this.status = Some(e.to_string()),
                                                                    }
                                                                    cx.notify();
                                                                });
                                                            }).detach();
                                                        }
                                                    })),
                                            )
                                        }),
                                )
                            })
                            .when(self.tab == Tab::CloudSync && self.sync_creds.is_some(), |body| {
                                use crate::notes::ConflictChoice;
                                body.child(Button::new("review-note-conflicts")
                                    .label(tr("查看便签冲突", "Review note conflicts"))
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|v, _, window, cx| v.review_conflicts(None, window, cx))))
                                .children(self.note_conflicts.iter().enumerate().map(|(index, item)| {
                                    let preview = |label: &str, draft: &crate::notes::Draft, recycled: bool| {
                                        let state = if recycled { tr("（回收站）", " (recycled)") } else { "" };
                                        format!("{label}{state} · {}\n{}\n{}", draft.title, draft.category, draft.body)
                                    };
                                    div().flex().flex_col().flex_shrink_0().gap_2().p_3()
                                        .border_1().border_color(cx.theme().border).rounded_md()
                                        .child(preview(tr("本地", "Local"), &item.local, item.local_recycled))
                                        .child(match &item.remote {
                                            Some(remote) => preview(tr("远端", "Remote"), remote, item.remote_recycled),
                                            None => tr("远端已删除", "Deleted remotely").to_owned(),
                                        })
                                        .child(div().flex().gap_2().children([
                                            ("local", tr("保留本地", "Keep local"), ConflictChoice::Local),
                                            ("remote", tr("采用远端", "Use remote"), ConflictChoice::Remote),
                                            ("both", tr("本地另存副本并采用远端", "Copy local text and use remote"), ConflictChoice::Both),
                                        ].into_iter().map(|(key, label, choice)| {
                                            let conflict = item.clone();
                                            Button::new((key, index)).label(label).disabled(self.busy)
                                                .on_click(cx.listener(move |v, _, window, cx| {
                                                    v.review_conflicts(Some((conflict.clone(), choice)), window, cx)
                                                }))
                                        })))
                                }))
                            })
                            .when(self.tab == Tab::DataBackup, |body| {
                                let data_path = crate::storage::data_directory()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_else(|_| "unknown".to_owned());
                                body.child(crate::i18n::tr_format!("数据目录：{data_path}", "Data directory: {data_path}"))
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .child(div().flex_1().child(crate::field_style::hover(&self.large_files_input, Input::new(&self.large_files_input))))
                                            .child(Button::new("save-large-dir").label(crate::i18n::tr("设置大文件目录", "Set Large Files Dir")).on_click(
                                                cx.listener(|v, _, _, cx| {
                                                    let raw = v.large_files_input.read(cx).value().trim().to_owned();
                                                    if raw.is_empty() {
                                                        v.host.large_files_directory = None;
                                                        v.save_host(cx);
                                                    } else {
                                                        let p = PathBuf::from(raw);
                                                        match HostSettings::validate_large_files_dir(&p) {
                                                            Ok(()) => {
                                                                v.host.large_files_directory = Some(p);
                                                                v.save_host(cx);
                                                            }
                                                            Err(e) => {
                                                                v.status = Some(e.to_string());
                                                                cx.notify();
                                                            }
                                                        }
                                                    }
                                                }),
                                            )),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap_2()
                                            .child(Checkbox::new("bk-settings").label(crate::i18n::tr("设置", "Settings")).checked(self.backup_scope.settings).on_click(cx.listener(|v, c: &bool, _, cx| { v.backup_scope.settings = *c; cx.notify(); })))
                                            .child(Checkbox::new("bk-launcher").label(crate::i18n::tr("启动器", "Launcher")).checked(self.backup_scope.launcher).on_click(cx.listener(|v, c: &bool, _, cx| { v.backup_scope.launcher = *c; cx.notify(); })))
                                            .child(Checkbox::new("bk-clip").label(crate::i18n::tr("剪贴板", "Clipboard")).checked(self.backup_scope.clipboard).on_click(cx.listener(|v, c: &bool, _, cx| { v.backup_scope.clipboard = *c; cx.notify(); })))
                                            .child(Checkbox::new("bk-notes").label(crate::i18n::tr("便签", "Notes")).checked(self.backup_scope.notes).on_click(cx.listener(|v, c: &bool, _, cx| { v.backup_scope.notes = *c; cx.notify(); })))
                                            .child(Checkbox::new("bk-ocr").label(crate::i18n::tr("截图与 OCR", "Screenshots/OCR")).checked(self.backup_scope.screenshots_ocr).on_click(cx.listener(|v, c: &bool, _, cx| { v.backup_scope.screenshots_ocr = *c; cx.notify(); })))
                                            .child(Checkbox::new("bk-ai").label(crate::i18n::tr("AI 配置", "AI Configuration")).checked(self.backup_scope.ai_config).on_click(cx.listener(|v, c: &bool, _, cx| { v.backup_scope.ai_config = *c; cx.notify(); })))
                                            .child(Checkbox::new("bk-cards").label(crate::i18n::tr("桌面卡片", "Desktop Cards")).checked(self.backup_scope.desktop_cards).on_click(cx.listener(|v, c: &bool, _, cx| { v.backup_scope.desktop_cards = *c; cx.notify(); }))),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .child(Button::new("bk-export").label(crate::i18n::tr("导出备份", "Export Backup")).disabled(self.busy).on_click(cx.listener(|v, _, window, cx| v.export_backup(window, cx))))
                                            .child(Button::new("bk-import").label(crate::i18n::tr("恢复备份", "Restore Backup")).disabled(self.busy).on_click(cx.listener(|v, _, window, cx| v.import_backup(window, cx))))
                                            .child(Button::new("open-crash-log").label(crate::i18n::tr("崩溃诊断", "Crash Diagnostics")).ghost().on_click(cx.listener(|v, _, _, cx| {
                                                if let Ok(dir) = crate::storage::data_directory() {
                                                    let log = platform::host::crash_log_path(&dir);
                                                    if log.exists() {
                                                        let _ = platform::host::reveal_in_explorer(&log);
                                                    } else {
                                                        v.status = Some(crate::i18n::tr("暂无崩溃日志", "No crash logs recorded").to_owned());
                                                        cx.notify();
                                                    }
                                                }
                                            }))),
                                    )
                            })
                            .when(self.tab == Tab::UpdatesAbout, |body| {
                                body.child(format!("spark233 v{} (GPUI Kit 0.12.0 · GPL-3.0 + Apache-2.0)", updates::DISPLAY_VERSION))
                                    .child(crate::field_style::hover(&self.mirror_input, Input::new(&self.mirror_input)))
                                    .child(
                                        Checkbox::new("upd-auto")
                                            .label(crate::i18n::tr("自动检查更新", "Check for updates automatically"))
                                            .checked(self.host.update.auto_update)
                                            .on_click(cx.listener(|v, c: &bool, _, cx| {
                                                v.host.update.auto_update = *c;
                                                v.save_host(cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("upd-check")
                                            .label(crate::i18n::tr("检查更新", "Check for Updates"))
                                            .disabled(self.busy)
                                            .on_click(cx.listener(|v, _, window, cx| v.check_updates(window, cx))),
                                    )
                                    .when_some(self.update_info.clone(), |col, info| {
                                        let url = info.html_url.clone();
                                        let can_install = info.asset_url.is_some()
                                            && info.checksums_url.is_some();
                                        let install_info = info.clone();
                                        col.child(crate::i18n::tr_format!("版本 {}：{}", "Version {}: {}", info.version, info.notes))
                                            .child(
                                                div()
                                                    .flex()
                                                    .gap_2()
                                                    .when(can_install, |row| {
                                                        row.child(
                                                            Button::new("upd-install")
                                                                .label(crate::i18n::tr("下载、校验并安装", "Download, Verify & Install"))
                                                                .disabled(self.busy)
                                                                .on_click(cx.listener(
                                                                    move |v, _, window, cx| {
                                                                        let info = install_info.clone();
                                                                        v.busy = true;
                                                                        v.status = Some(
                                                                            crate::i18n::tr("正在下载并校验 SHA-256…", "Downloading and verifying SHA-256...")
                                                                                .to_owned(),
                                                                        );
                                                                        cx.notify();
                                                                        let job = cx.background_spawn(
                                                                            async move {
                                                                                let dir = crate::storage::data_directory()?;
                                                                                let staged = updates::download_and_stage_update(&info, &dir).await?;
                                                                                Ok::<_, Box<dyn std::error::Error + Send + Sync>>((staged, dir))
                                                                            },
                                                                        );
                                                                        cx.spawn_in(
                                                                            window,
                                                                            async move |view, cx| {
                                                                                let res = job.await;
                                                                                let _ = view.update(cx, |this, cx| {
                                                                                    this.busy = false;
                                                                                    match res {
                                                                                        Ok((staged, dir)) => {
                                                                                            this.status = Some(crate::i18n::tr("更新已准备就绪，正在重启…", "Update staged; restarting...").to_owned());
                                                                                            if let Err(error) = super::request_update_install(staged, dir, cx) {
                                                                                                this.status = Some(error);
                                                                                                cx.notify();
                                                                                            }
                                                                                        }
                                                                                        Err(e) => {
                                                                                            this.status = Some(e.to_string());
                                                                                            cx.notify();
                                                                                        }
                                                                                    }
                                                                                });
                                                                            },
                                                                        )
                                                                        .detach();
                                                                    },
                                                                )),
                                                        )
                                                    })
                                                    .child(
                                                        Button::new("upd-open")
                                                            .label(crate::i18n::tr("打开发布页面", "Open Release Page"))
                                                            .on_click(move |_, _, _| {
                                                                let _ = platform::host::open_target(
                                                                    &url, None, false,
                                                                );
                                                            }),
                                                    ),
                                            )
                                    })
                            }),
                            ),
                    ),
            )
            .when_some(self.status.clone(), |pane, msg| {
                pane.child(
                    div()
                        .id("settings-status")
                        .role(Role::Status)
                        .aria_label(msg.clone())
                        .px_3()
                        .pb_2()
                        .child(Alert::info("settings-status-alert", msg)),
                )
            })
    }
}
