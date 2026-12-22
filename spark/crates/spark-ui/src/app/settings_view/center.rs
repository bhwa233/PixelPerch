//! A single GPUI settings document for the managed PixelPerch bundle.
use super::super::ipc::settings_protocol::{Kind, Request, Response, Setting};
use super::*;
use gpui_kit::component::{
    input::InputEvent,
    slider::{Slider, SliderEvent, SliderState},
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, Write};

pub(super) struct Center {
    pub active: bool,
    pub recording: Option<String>,
    google_key: Entity<InputState>,
    google_saved: bool,
    google_status: Option<String>,
    google_testing: bool,
    search: Entity<InputState>,
    scroll: ScrollHandle,
    nav: ScrollHandle,
    before: Point<Pixels>,
    query: String,
    rows: Vec<Setting>,
    sliders: HashMap<String, Entity<SliderState>>,
    selected: String,
    jump: Option<String>,
    sender: Option<async_channel::Sender<Request>>,
    loading: bool,
    error: Option<String>,
    fields: HashMap<String, Entity<InputState>>,
}

fn chinese() -> bool {
    crate::i18n::current() == crate::i18n::ResolvedLanguage::ZhHans
}

impl Center {
    pub(super) fn new(window: &mut Window, cx: &mut Context<SettingsView>) -> Self {
        cx.observe_window_activation(window, |view, window, cx| {
            if !window.is_window_active() {
                view.stop_hotkey_recording(cx);
            }
        })
        .detach();
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr(
                "搜索设置或快捷键    Ctrl+F",
                "Search settings or shortcuts    Ctrl+F",
            ))
        });
        cx.subscribe(&search, |view, field, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let q = field.read(cx).value().trim().to_lowercase();
                let c = &mut view.center;
                if q == c.query {
                    return;
                }
                if c.query.is_empty() {
                    c.before = c.scroll.offset();
                }
                c.query = q;
                c.jump = None;
                c.scroll.set_offset(if c.query.is_empty() {
                    c.before
                } else {
                    point(px(0.), px(0.))
                });
                c.nav.set_offset(point(px(0.), px(0.)));
                cx.notify();
            }
        })
        .detach();
        Self {
            google_key: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("Google API Key")
            }),
            google_saved: crate::translation::configured(),
            google_status: None,
            google_testing: false,
            active: false,
            recording: None,
            search,
            scroll: ScrollHandle::new(),
            nav: ScrollHandle::new(),
            before: point(px(0.), px(0.)),
            query: String::new(),
            rows: vec![],
            sliders: HashMap::new(),
            selected: String::new(),
            jump: None,
            sender: None,
            loading: false,
            error: None,
            fields: HashMap::new(),
        }
    }
}

// One reader and one writer per child, never on the GPUI thread.
fn worker(
    rx: async_channel::Receiver<Request>,
    tx: async_channel::Sender<Response>,
) -> std::io::Result<()> {
    let mut input = std::io::stdin().lock();

    while let Ok(req) = rx.recv_blocking() {
        {
            let mut output = std::io::stdout().lock();
            writeln!(output, "perch:{}", serde_json::to_string(&req)?)?;
            output.flush()?;
        }
        let mut line = String::new();
        if input.read_line(&mut line)? == 0 {
            break;
        }
        let response = serde_json::from_str(&line)?;
        if tx.send_blocking(response).is_err() {
            break;
        }
    }
    Ok(())
}

fn label(section: &str) -> &str {
    if !chinese() {
        return section;
    }
    match section {
        "Translation" => "翻译",
        "Screenshots" => "截图",
        "General" => "常规",
        "Appearance" => "外观",
        "Behaviour" => "行为",
        "Popups" => "弹窗",
        "Taskbar" => "任务栏",
        "Tabs" => "功能面板",
        "Keyboard shortcuts" => "快捷键",
        "AI" => "AI",
        "Music" => "音乐",
        "Calendar" => "日历",
        "Notifications" => "通知",
        "Cloud sync" => "云同步",
        "Launcher" => "启动器",
        "Clipboard" => "剪贴板",
        "Data & about" => "数据和关于",
        _ => section,
    }
}

fn update_action(rows: &[Setting]) -> Option<&Setting> {
    rows.iter()
        .find(|r| matches!(r.id.as_str(), "pp.check" | "pp.pause" | "pp.install"))
}

fn groups(rows: impl Iterator<Item = Setting>, q: &str) -> Vec<(String, Vec<Setting>)> {
    let mut out: Vec<(String, Vec<Setting>)> = Vec::new();
    for row in rows {
        if !q.is_empty() {
            let alias = match row.section.as_str() {
                _ if row.id == "pp.general.updates" => "立即检查 检查更新 Check now",
                "Taskbar" => "dock 程序坞",
                "Keyboard shortcuts" => "热键 hotkey",
                "Cloud sync" => "云端 同步 配对 sync",
                _ => "",
            };
            let hay = format!(
                "{} {} {} {} {} {} {} {} {}",
                if row.id.contains("screenshot") {
                    "截图 截屏 capture"
                } else {
                    ""
                },
                row.section,
                label(&row.section),
                alias,
                row.title,
                row.description,
                row.keywords,
                if row.id.starts_with("draft.") {
                    String::new()
                } else {
                    row.text()
                },
                row.options
                    .iter()
                    .map(|(name, _)| name.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
            )
            .to_lowercase();
            if !q.split_whitespace().all(|term| hay.contains(term)) {
                continue;
            }
        }
        if let Some((_, items)) = out.iter_mut().find(|(name, _)| name == &row.section) {
            items.push(row)
        } else {
            out.push((row.section.clone(), vec![row]))
        }
    }
    out.sort_by_key(|(name, _)| match name.as_str() {
        "Keyboard shortcuts" => 1,
        "Launcher" => 2,
        "Clipboard" => 3,
        "Cloud sync" => 4,
        "Data & about" => 6,
        "General" => 0,
        _ => 5,
    });
    out
}

impl SettingsView {
    pub(super) fn open_center(
        &mut self,
        tab: Option<Tab>,
        translation: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !cx
            .try_global::<super::super::ManagedMode>()
            .is_some_and(|m| m.0)
        {
            return;
        }
        self.center.active = true;
        self.center.sliders.clear();
        self.center.fields.clear();
        self.center.jump = match tab {
            Some(Tab::CloudSync) => Some("Cloud sync".into()),
            Some(Tab::DataBackup) => Some("Data & about".into()),
            _ => None,
        };
        if translation {
            self.center.jump = Some("Translation".into());
        }
        if tab.is_some() || translation {
            self.center
                .search
                .update(cx, |s, cx| s.set_value("", window, cx));
            self.center.query.clear();
        }
        if self.center.sender.is_none() && std::env::var_os("PIXELPERCH_SETTINGS_PIPE").is_some() {
            let (send, rx) = async_channel::unbounded();
            let (tx, responses) = async_channel::unbounded();
            self.center.sender = Some(send);
            std::thread::spawn(move || {
                let _ = worker(rx, tx);
            });
            cx.spawn_in(window, async move |view, cx| {
                while let Ok(response) = responses.recv().await {
                    let busy = response.busy;
                    if view
                        .update(cx, |v, cx| {
                            if !response.rows.is_empty()
                                && !v.center.rows.is_empty()
                                && response.rows.len() != v.center.rows.len()
                                && !v.center.selected.is_empty()
                                && v.center.jump.is_none()
                            {
                                v.center.jump = Some(v.center.selected.clone());
                            }
                            v.center.loading = false;
                            if response.error.is_some() {
                                v.center.sliders.clear();
                            }
                            v.center.error = response.error;
                            if !response.rows.is_empty() {
                                v.center.rows = response.rows;
                            }
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                    if busy {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(500))
                            .await;
                        let _ = view.update(cx, |v, _| {
                            if v.center.active && !v.center.loading {
                                v.host_request(Request::default());
                            }
                        });
                    }
                }
                let _ = view.update(cx, |v, cx| {
                    v.center.loading = false;
                    v.center.error = Some(tr("主程序连接已断开", "Host disconnected").into());
                    cx.notify();
                });
            })
            .detach();
        }
        self.host_request(Request::default());
        cx.notify();
    }

    fn host_request(&mut self, req: Request) {
        self.center.loading = self
            .center
            .sender
            .as_ref()
            .is_some_and(|s| s.try_send(req).is_ok());
        if !self.center.loading {
            self.center.error = Some(tr("请重启 PixelPerch 主程序", "Restart PixelPerch").into());
        }
    }

    pub(super) fn change_center(
        &mut self,
        id: String,
        value: Value,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.status = None;
        self.center.error = None;
        if id.starts_with("pp.") {
            if id == "pp.theme" {
                self.center.sliders.clear();
            }
            if id == "pp.general.language" {
                let req = Request {
                    id: "$language".into(),
                    value: value.clone(),
                    chinese: chinese(),
                };
                if let Err(e) = self.apply_unified(&req, window, cx) {
                    self.status = Some(e);
                }
            }
            self.host_request(Request {
                id,
                value,
                chinese: chinese(),
            });
        } else {
            let req = Request {
                id: id.clone(),
                value,
                chinese: chinese(),
            };
            if let Err(error) = self.apply_unified(&req, window, cx) {
                self.status = Some(error);
            } else if id == "pair" && self.busy {
                self.sync_code
                    .update(cx, |s, cx| s.set_value("", window, cx));
            } else if !self.busy && self.status.is_none() {
                self.status = Some(tr("设置已保存", "Settings saved").into());
            }
        }
        cx.notify();
    }

    fn field(
        &mut self,
        row: &Setting,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        match row.id.as_str() {
            "draft.sync_server" => self.sync_server.clone(),
            "draft.sync_device" => self.sync_device.clone(),
            "draft.sync_code" => self.sync_code.clone(),
            "draft.engine_name" => self.engine_name.clone(),
            "draft.engine_keyword" => self.engine_keyword.clone(),
            "draft.engine_url" => self.engine_url.clone(),
            "draft.ql_name" => self.ql_name.clone(),
            "draft.ql_keyword" => self.ql_keyword.clone(),
            "draft.ql_target" => self.ql_target.clone(),
            _ => self
                .center
                .fields
                .entry(row.id.clone())
                .or_insert_with(|| {
                    cx.new(|cx| {
                        let mut state = InputState::new(window, cx);
                        state.set_value(row.text(), window, cx);
                        state
                    })
                })
                .clone(),
        }
    }

    fn slider(&mut self, row: &Setting, cx: &mut Context<Self>) -> AnyElement {
        let id = row.id.clone();
        let index = row
            .options
            .iter()
            .position(|(_, v)| *v == row.value)
            .unwrap_or(0);
        let slider = self.center.sliders.entry(id.clone()).or_insert_with(|| {
            let state = cx.new(|_| {
                SliderState::new()
                    .max((row.options.len() - 1) as f32)
                    .step(1.)
                    .default_value(index as f32)
            });
            let options = row.options.clone();
            cx.subscribe(&state, move |view, _, event: &SliderEvent, cx| {
                if let SliderEvent::Release(value) = event
                    && let Some((_, v)) = options.get(value.start().round() as usize)
                {
                    view.host_request(Request {
                        id: id.clone(),
                        value: v.clone(),
                        chinese: chinese(),
                    });
                }
                cx.notify();
            })
            .detach();
            state
        });
        let current = slider.read(cx).value().start().round() as usize;
        div()
            .flex()
            .items_center()
            .gap_3()
            .text_sm()
            .child(row.options[current.min(row.options.len() - 1)].0.clone())
            .child(
                div()
                    .w(px(158.))
                    .child(Slider::new(slider).accessibility_label(row.title.clone())),
            )
            .into_any_element()
    }

    fn test_google(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.center.google_testing {
            return;
        }
        let input = self.center.google_key.read(cx).value().trim().to_owned();
        self.center
            .google_key
            .update(cx, |s, cx| s.set_value("", window, cx));
        self.center.google_testing = true;
        self.center.google_status = Some(tr("正在测试连接…", "Testing connection…").into());
        let job =
            cx.background_spawn(async move { crate::translation::test_and_save(input).await });
        cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |v, cx| {
                v.center.google_testing = false;
                v.center.google_status = Some(match result {
                    Ok(text) => {
                        v.center.google_saved = true;
                        tr("已连接并加密保存", "Connected and saved securely").to_owned()
                            + " · 记账 → "
                            + &text
                    }
                    Err(error) => error.to_owned(),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn control(
        &mut self,
        row: &Setting,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let id = row.id.clone();
        let key = SharedString::from(format!("control:{id}"));
        if matches!(id.as_str(), "pp.pause" | "pp.check") {
            let diagnostics = row.description.clone();
            return div()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new(key)
                                .small()
                                .label(row.title.clone())
                                .disabled(!row.enabled)
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.change_center(id.clone(), Value::Null, w, cx)
                                })),
                        )
                        .when(row.value["cancel"] == true, |d| {
                            d.child(
                                Button::new("cancel-update")
                                    .small()
                                    .label(tr("取消下载", "Cancel download"))
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.change_center(
                                            "pp.cancel-update".into(),
                                            Value::Null,
                                            w,
                                            cx,
                                        )
                                    })),
                            )
                        }),
                )
                .when(row.value["failed"] == true, |d| {
                    d.child(
                        Button::new("copy-update")
                            .small()
                            .ghost()
                            .label(tr("复制诊断信息", "Copy diagnostics"))
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    diagnostics.clone(),
                                ))
                            }),
                    )
                    .child(
                        Button::new("manual-update")
                            .small()
                            .ghost()
                            .label(tr("手动下载安装包", "Download manually"))
                            .on_click(cx.listener(|v, _, w, cx| {
                                v.change_center("pp.manual-update".into(), Value::Null, w, cx)
                            })),
                    )
                })
                .into_any_element();
        }
        if id == "draft.google_key" {
            let input = &self.center.google_key;
            return div()
                .w(px(270.))
                .child(crate::field_style::hover(
                    input,
                    Input::new(input)
                        .disabled(self.center.google_testing)
                        .cleanable(true),
                ))
                .into_any_element();
        }
        if id == "google-test" {
            return div()
                .flex()
                .gap_2()
                .when(self.center.google_saved, |d| {
                    d.child(
                        Button::new("forget-google")
                            .label(tr("删除密钥", "Remove key"))
                            .small()
                            .disabled(self.center.google_testing)
                            .on_click(cx.listener(|v, _, w, cx| {
                                if crate::translation::remove().is_ok() {
                                    v.center.google_saved = false;
                                    v.center
                                        .google_key
                                        .update(cx, |s, cx| s.set_value("", w, cx));
                                    v.center.google_status =
                                        Some(tr("已删除密钥", "Key removed").into());
                                } else {
                                    v.center.google_status =
                                        Some(tr("删除失败", "Could not remove key").into());
                                }
                                cx.notify();
                            })),
                    )
                })
                .child(
                    Button::new(key)
                        .small()
                        .primary()
                        .label(tr("测试连接并保存", "Test and save"))
                        .disabled(self.center.google_testing)
                        .on_click(cx.listener(|v, _, w, cx| v.test_google(w, cx))),
                )
                .into_any_element();
        }
        let text = row.text();
        match row.kind {
            Kind::Info => div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element(),
            Kind::Toggle => {
                let toggle = Switch::new(key)
                    .checked(row.value == json!(true))
                    .disabled(!row.enabled)
                    .accessibility_label(row.title.clone())
                    .on_click(cx.listener(move |v, checked: &bool, w, cx| {
                        v.change_center(id.clone(), json!(checked), w, cx)
                    }));
                if row.id != "pp.general.updates" {
                    return toggle.into_any_element();
                }
                // Use the host action even when Data & about is filtered out.
                let Some(action) = update_action(&self.center.rows) else {
                    return toggle.into_any_element();
                };
                let target = action.id.clone();
                let label =
                    if target == "pp.check" && action.enabled && action.value["cancel"] != true {
                        tr("立即检查", "Check now").to_string()
                    } else {
                        action.title.clone()
                    };
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        Button::new("check-update-now")
                            .small()
                            .label(label)
                            .disabled(!action.enabled || self.center.loading)
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.change_center(target.clone(), Value::Null, w, cx)
                            })),
                    )
                    .child(toggle)
                    .into_any_element()
            }
            Kind::Choice if row.keywords.ends_with(" @slider") => self.slider(row, cx),
            Kind::Choice => {
                let selected = row
                    .options
                    .iter()
                    .find(|(_, v)| *v == row.value)
                    .map(|(name, _)| name.clone())
                    .unwrap_or(text);
                let weak = cx.weak_entity();
                let options = row.options.clone();
                Button::new(key)
                    .label(selected)
                    .small()
                    .accessibility_label(row.title.clone())
                    .dropdown_menu(move |menu, _, _| {
                        options.iter().fold(menu, |menu, (name, value)| {
                            let weak = weak.clone();
                            let id = id.clone();
                            let value = value.clone();
                            menu.item(PopupMenuItem::new(name.clone()).on_click(
                                move |_, window, cx| {
                                    let _ = weak.update(cx, |v, cx| {
                                        v.change_center(id.clone(), value.clone(), window, cx)
                                    });
                                },
                            ))
                        })
                    })
                    .into_any_element()
            }
            Kind::Text => {
                let input = self.field(row, window, cx);
                let draft = id.starts_with("draft.");
                let code = id == "draft.sync_code";
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div().w(px(if code { 185. } else { 254. })).child(
                            crate::field_style::hover(
                                &input,
                                Input::new(&input)
                                    .cleanable(true)
                                    .when(code, |i| i.mask_toggle()),
                            ),
                        ),
                    )
                    .when(!draft, |d| {
                        d.child(Button::new(key).small().label(tr("保存", "Save")).on_click(
                            cx.listener(move |v, _, w, cx| {
                                let value = input.read(cx).value().trim().to_owned();
                                v.change_center(id.clone(), json!(value), w, cx)
                            }),
                        ))
                    })
                    .into_any_element()
            }
            Kind::Action => {
                let caption = match id.as_str() {
                    "pair" => tr("配对", "Pair"),
                    "sync" => tr("同步", "Sync"),
                    "revoke" => tr("取消配对", "Unpair"),
                    "pp.scan" => tr("扫描应用", "Scan"),
                    "pp.check" | "pp.install" => &row.title,
                    s if s.starts_with("remove-") || s.starts_with("pp.remove.") => {
                        tr("移除", "Remove")
                    }
                    s if s.contains("paste") => tr("粘贴链接", "Paste link"),
                    s if s.starts_with("pp.add.") || s.starts_with("add-") => tr("添加", "Add"),
                    "export" => tr("导出", "Export"),
                    "import" => tr("恢复", "Restore"),
                    "conflicts" => tr("查看冲突", "Review"),
                    "clear-web-history" => tr("清空", "Clear"),
                    "unhide-apps" => tr("恢复显示", "Restore"),
                    _ => tr("打开", "Open"),
                }
                .to_owned();
                Button::new(key)
                    .label(caption)
                    .small()
                    .disabled(!row.enabled)
                    .when(id == "pair", |b| b.primary())
                    .on_click(cx.listener(move |v, _, w, cx| {
                        v.change_center(id.clone(), Value::Null, w, cx)
                    }))
                    .into_any_element()
            }
            Kind::Hotkey => {
                let recording = self.center.recording.as_ref() == Some(&id);
                let off = id.clone();
                let reset = id.clone();
                div()
                    .flex()
                    .gap_1()
                    .items_center()
                    .child(
                        Button::new(key)
                            .small()
                            .label(if recording {
                                tr("按下组合键…", "Press keys…").to_owned()
                            } else {
                                text
                            })
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.stop_hotkey_recording(cx);
                                if !recording {
                                    v.record_hotkey(HotkeyField::Launcher, w, cx);
                                    if v.recording_hotkey.is_some() {
                                        v.center.recording = Some(id.clone());
                                    }
                                }
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("off:{off}")))
                            .small()
                            .ghost()
                            .label(tr("禁用", "Disable"))
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.stop_hotkey_recording(cx);
                                v.change_center(off.clone(), json!("off"), w, cx)
                            })),
                    )
                    .when_some(row.default.clone(), |d, default| {
                        d.child(
                            Button::new(SharedString::from(format!("reset:{reset}")))
                                .small()
                                .ghost()
                                .label(tr("恢复默认", "Reset"))
                                .on_click(cx.listener(move |v, _, w, cx| {
                                    v.stop_hotkey_recording(cx);
                                    v.change_center(reset.clone(), default.clone(), w, cx)
                                })),
                        )
                    })
                    .into_any_element()
            }
        }
    }

    fn render_center(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::scroll::ScrollableElement;
        let mut snapshot = self.unified_snapshot(chinese(), cx);
        if let Some(row) = snapshot.rows.iter_mut().find(|r| r.id == "google-test") {
            row.description = self.center.google_status.clone().unwrap_or_else(|| {
                if self.center.google_saved {
                    tr(
                        "已配置 · 留空可测试已保存的密钥",
                        "Configured · Leave blank to test the saved key",
                    )
                    .into()
                } else {
                    tr(
                        "用「记账」测试，成功后保存",
                        "Translates 记账 and saves the key on success",
                    )
                    .into()
                }
            });
        }
        let mut sections = groups(
            self.center
                .rows
                .iter()
                .cloned()
                .chain(snapshot.rows.into_iter().filter(|r| r.id != "sync-state")),
            &self.center.query,
        );
        for (section, items) in &mut sections {
            if section == "Keyboard shortcuts" {
                items.sort_by_key(|r| match r.kind {
                    Kind::Hotkey => 0,
                    Kind::Toggle => 1,
                    _ => 2,
                });
            }
            if section == "Launcher" {
                items.sort_by_key(|r| match r.id.as_str() {
                    s if s.starts_with("draft.engine") => 1,
                    "add-engine" => 2,
                    s if s.starts_with("draft.ql") => 3,
                    "add-link" => 4,
                    s if s.starts_with("remove-link") => 5,
                    _ => 0,
                });
            }
        }
        let handle = self.center.scroll.clone();
        let names = sections
            .iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        if (!self.center.loading || !self.center.rows.is_empty())
            && let Some(name) = self.center.jump.take()
            && let Some(i) = names.iter().position(|n| n == &name)
        {
            handle.scroll_to_top_of_item(i);
            self.center.selected = name;
            self.center.nav.scroll_to_item(i);
        }
        let weak = cx.weak_entity();
        window.on_next_frame(move |_, cx| {
            let _ = weak.update(cx, |v, cx| {
                let s = &v.center.scroll;
                let visible = (0..names.len())
                    .rev()
                    .find(|&i| {
                        s.bounds_for_item(i)
                            .is_some_and(|b| b.top() + s.offset().y <= s.bounds().top() + px(26.))
                    })
                    .unwrap_or(0);
                if let Some(name) = names.get(visible)
                    && v.center.selected != *name
                {
                    v.center.selected = name.clone();
                    v.center.nav.scroll_to_item(visible);
                    cx.notify();
                }
            });
        });
        let bg = cx.theme().background;
        let side = cx.theme().sidebar;
        let card = cx.theme().group_box;
        let border = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let active = cx.theme().list_active;
        let primary = cx.theme().primary;
        let mut nav = div()
            .id("settings-directory")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.center.nav)
            .flex()
            .flex_col()
            .gap_1();
        let mut body = div()
            .id("settings-document")
            .role(Role::ScrollView)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&handle)
            .flex()
            .flex_col()
            .px_6()
            .py_4()
            .gap_5()
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()));
        for (i, (section, items)) in sections.iter().enumerate() {
            let name = section.clone();
            let selected = self.center.selected == *section;
            let icon = match section.as_str() {
                "Keyboard shortcuts" => IconName::Keyboard,
                "Launcher" => IconName::Search,
                "Clipboard" => IconName::Clipboard,
                "Cloud sync" => IconName::Cloud,
                "Data & about" => IconName::Info,
                "Tabs" => IconName::LayoutDashboard,
                "Appearance" => IconName::Palette,
                "Taskbar" => IconName::Monitor,
                "Music" => IconName::Music,
                "Calendar" => IconName::Calendar,
                "Notifications" => IconName::Bell,
                "General" => IconName::Settings,
                _ => IconName::Settings,
            };
            nav = nav.child(
                div()
                    .id(("anchor", i))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded_md()
                    .cursor_pointer()
                    .h(px(34.))
                    .px_2()
                    .text_sm()
                    .hover(|d| d.bg(active))
                    .when(selected, |d| d.bg(active).text_color(primary))
                    .child(Icon::new(icon).size(px(15.)))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(label(section).to_owned()),
                    )
                    .when(!self.center.query.is_empty(), |d| {
                        d.child(div().text_xs().child(items.len().to_string()))
                    })
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.stop_hotkey_recording(cx);
                        v.center.jump = Some(name.clone());
                        cx.notify();
                    })),
            );
            let mut part = div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap_2()
                .pt_1()
                .child(
                    div()
                        .id(("heading", i))
                        .role(Role::Heading)
                        .text_size(px(19.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(label(section).to_owned()),
                );
            if section == "Cloud sync" {
                let status = if let Some(creds) = &self.sync_creds {
                    format!("{} · {}", tr("已配对", "Paired"), creds.device_name)
                } else {
                    tr(
                        "填写设备名称和六位配对码，然后点击「配对设备」。",
                        "Enter the device name and six-digit code, then select Pair device.",
                    )
                    .to_string()
                };
                part = part.child(div().text_sm().text_color(primary).child(status));
            }
            for row in items {
                let ctrl = self.control(row, window, cx);
                let update_status = (row.id == "pp.general.updates")
                    .then(|| update_action(&self.center.rows))
                    .flatten()
                    .map(|action| action.description.clone())
                    .filter(|text| !text.trim_end().ends_with('·') && !text.is_empty());
                part = part.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .px_4()
                        .py_3()
                        .rounded_lg()
                        .bg(card)
                        .border_1()
                        .border_color(border)
                        .flex_shrink_0()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_sm()
                                        .font_weight(FontWeight::MEDIUM)
                                        .child(row.title.clone()),
                                )
                                .when_some(
                                    row.value.get("percent").and_then(Value::as_u64),
                                    |d, percent| {
                                        d.child(
                                            div()
                                                .w_full()
                                                .h(px(5.))
                                                .rounded_full()
                                                .bg(border)
                                                .child(
                                                    div().h_full().rounded_full().bg(primary).w(
                                                        relative(percent.min(100) as f32 / 100.),
                                                    ),
                                                ),
                                        )
                                    },
                                )
                                .when_some(update_status, |d, status| {
                                    d.child(div().text_xs().text_color(muted).child(status))
                                })
                                .when(!row.description.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .text_xs()
                                            .text_color(muted)
                                            .child(row.description.clone()),
                                    )
                                }),
                        )
                        .child(ctrl),
                );
            }
            body = body.child(part);
        }
        if sections.is_empty() {
            body = body
                .child(
                    div()
                        .pt_8()
                        .text_color(muted)
                        .child(tr("未找到相关设置", "No matching settings")),
                )
                .child(
                    Button::new("reset-search")
                        .label(tr("清空搜索", "Clear search"))
                        .on_click(cx.listener(|v, _, w, cx| {
                            v.center.search.update(cx, |s, cx| s.set_value("", w, cx))
                        })),
                );
        } else {
            body = body.child(
                div()
                    .flex_shrink_0()
                    .h((handle.bounds().size.height - px(150.)).max(px(380.))),
            );
        }
        let status = self
            .center
            .error
            .clone()
            .or_else(|| self.status.clone())
            .unwrap_or_else(|| {
                if self.center.loading {
                    tr("正在读取设置…", "Loading settings…").into()
                } else {
                    format!("PixelPerch  {}", updates::DISPLAY_VERSION)
                }
            });
        div()
            .size_full()
            .flex()
            .bg(bg)
            .text_color(cx.theme().foreground)
            .capture_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                let k = &e.keystroke;
                if k.key == "escape" {
                    if v.recording_hotkey.is_some() {
                        v.stop_hotkey_recording(cx);
                    } else if !v.center.query.is_empty() {
                        v.center.search.update(cx, |s, cx| s.set_value("", w, cx));
                    } else {
                        v.hide(w, cx);
                    }
                } else if k.modifiers.control && k.key == "f" && v.recording_hotkey.is_none() {
                    v.center.search.read(cx).focus_handle(cx).focus(w, cx);
                } else {
                    return;
                }
                w.prevent_default();
                cx.stop_propagation();
            }))
            .child(
                div()
                    .w(px(195.))
                    .bg(side)
                    .border_r_1()
                    .border_color(border)
                    .p_3()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_center()
                            .h(px(46.))
                            .px_2()
                            .window_control_area(WindowControlArea::Drag)
                            .child(
                                Icon::new(IconName::Settings)
                                    .size(px(19.))
                                    .text_color(primary),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(tr("PixelPerch 设置", "PixelPerch Settings")),
                            ),
                    )
                    .child(nav),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .h(px(58.))
                            .pl_6()
                            .pr_3()
                            .border_b_1()
                            .border_color(border)
                            .flex_shrink_0()
                            .child(div().w(px(315.)).child(crate::field_style::hover(
                                &self.center.search,
                                Input::new(&self.center.search).cleanable(true),
                            )))
                            .child(
                                div()
                                    .flex_1()
                                    .h_full()
                                    .window_control_area(WindowControlArea::Drag),
                            )
                            .child(super::super::chrome::window_caption_controls(
                                "settings-win",
                                window,
                                true,
                            ))
                            .child(
                                Button::new("close-settings")
                                    .icon(IconName::X)
                                    .small()
                                    .ghost()
                                    .accessibility_label(tr("关闭设置", "Close settings"))
                                    .on_click(cx.listener(|v, _, w, cx| v.hide(w, cx))),
                            ),
                    )
                    .child(body.vertical_scrollbar(&handle))
                    .child(
                        div()
                            .id("settings-feedback")
                            .role(Role::Status)
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_5()
                            .py_2()
                            .border_t_1()
                            .border_color(border)
                            .flex_shrink_0()
                            .child(div().flex_1().min_w_0().text_xs().child(status))
                            .child(
                                Button::new("reload-settings")
                                    .small()
                                    .ghost()
                                    .label(tr("刷新", "Refresh"))
                                    .on_click(cx.listener(|v, _, w, cx| {
                                        v.refresh(cx);
                                        v.open_center(None, false, w, cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if cx
            .try_global::<super::super::ManagedMode>()
            .is_some_and(|m| m.0)
        {
            self.render_center(window, cx)
        } else {
            self.standalone(window, cx).into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Kind, Setting, groups};
    use core::prelude::v1::test;
    use serde_json::json;

    fn fixture(id: &str, section: &str, title: &str, value: &str) -> Setting {
        Setting {
            id: id.into(),
            section: section.into(),
            title: title.into(),
            description: String::new(),
            keywords: String::new(),
            kind: Kind::Text,
            value: json!(value),
            options: vec![],
            default: None,
            enabled: true,
        }
    }

    #[test]
    fn search_merges_host_and_companion_rows_and_omits_empty_categories() {
        let rows = vec![
            fixture("pp.fixed", "Keyboard shortcuts", "Search", "Ctrl+F"),
            fixture("pp.panel", "Tabs", "Tools", ""),
            fixture(
                "hotkey.screenshots",
                "Keyboard shortcuts",
                "Screenshot",
                "Alt+A",
            ),
        ];
        assert_eq!(
            groups(rows.clone().into_iter(), "keyboard shortcuts")[0]
                .1
                .len(),
            2
        );
        let result = groups(rows.clone().into_iter(), "alt+a");
        assert_eq!(result.len(), 1);
        assert_eq!(result[0].1[0].id, "hotkey.screenshots");
        assert_eq!(groups(rows.into_iter(), "截屏")[0].1.len(), 1);
    }

    #[test]
    fn manual_update_is_searchable_with_automatic_checks_off() {
        let rows = vec![
            fixture("pp.general.updates", "General", "自动检查更新", "false"),
            fixture("pp.install", "Data & about", "安装并重启", ""),
        ];
        for query in ["更新", "立即检查", "check now"] {
            let result = groups(rows.iter().cloned(), query);
            assert_eq!(result.len(), 1);
            assert_eq!(result[0].1[0].id, "pp.general.updates");
            assert_eq!(super::update_action(&rows).unwrap().id, "pp.install");
        }
    }

    #[test]
    fn search_does_not_reveal_pairing_draft_values() {
        let row = fixture("draft.sync_code", "Cloud sync", "Pairing code", "123456");
        assert!(groups([row].into_iter(), "123456").is_empty());
    }
}
