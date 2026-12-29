//! A single GPUI settings document for the managed PixelPerch bundle.
use super::super::ipc::settings_protocol::{Kind, Request, Response, Setting};
use super::*;
use crate::app::perch;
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
            InputState::new(window, cx)
                .placeholder(tr("搜索设置    Ctrl+F", "Search settings    Ctrl+F"))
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
        "Notch" => "刘海",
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

fn keycaps(text: &str, cx: &App) -> Div {
    let g = perch::glass(cx);
    let mut keys = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_1()
        .max_w(px(286.));
    for (i, part) in text.split('+').enumerate() {
        if i > 0 {
            keys = keys.child(div().text_xs().text_color(g.muted).child("+"));
        }
        keys = keys.child(
            div()
                .px_2()
                .py(px(2.))
                .rounded(px(6.))
                .bg(g.chip)
                .border_1()
                .border_color(g.line)
                .text_size(px(12.))
                .child(part.trim().to_owned()),
        );
    }
    keys
}

fn update_action(rows: &[Setting]) -> Option<&Setting> {
    rows.iter()
        .find(|r| matches!(r.id.as_str(), "pp.check" | "pp.pause" | "pp.install"))
}

fn groups(rows: impl Iterator<Item = Setting>, q: &str) -> Vec<(String, Vec<Setting>)> {
    let mut out: Vec<(String, Vec<Setting>)> = Vec::new();
    for mut row in rows {
        // The native catalog has several pages mixing shell and notch settings.
        // Group by UI purpose here, preserving the original request IDs.
        if row.section == "General" && row.id.starts_with("pp.island.") {
            row.section = "Behaviour".into();
        } else if row.section == "Appearance" && row.id.starts_with("pp.") {
            row.section = "Notch".into();
        }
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
    let order = [
        "General",
        "Appearance",
        "Behaviour",
        "Keyboard shortcuts",
        "Notch",
        "Taskbar",
        "Tabs",
        "Notifications",
        "Popups",
        "Launcher",
        "Clipboard",
        "Screenshots",
        "Translation",
        "AI",
        "Calendar",
        "Music",
        "Cloud sync",
        "Data & about",
    ];
    out.sort_by_key(|(name, _)| {
        order
            .iter()
            .position(|s| *s == name.as_str())
            .unwrap_or(order.len())
    });
    for (name, rows) in &mut out {
        if name == "General" {
            rows.sort_by_key(|row| match row.id.as_str() {
                "pp.general.language" => 0,
                "pp.general.start_with_windows" => 1,
                "pp.general.show_tray_icon" => 2,
                "pp.general.updates" => 3,
                "pp.general.follow" => 4,
                _ => 5,
            })
        }
    }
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

    fn slider(&mut self, row: &Setting, window: &Window, cx: &mut Context<Self>) -> AnyElement {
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
            cx.subscribe_in(
                &state,
                window,
                move |view, _, event: &SliderEvent, window, cx| {
                    if let SliderEvent::Release(value) = event
                        && let Some((_, v)) = options.get(value.start().round() as usize)
                    {
                        view.change_center(id.clone(), v.clone(), window, cx);
                    }
                    cx.notify();
                },
            )
            .detach();
            state
        });
        let current = slider.read(cx).value().start().round() as usize;
        div()
            .flex()
            .items_center()
            .gap_3()
            .text_size(px(14.))
            .child(
                div().w(px(158.)).child(
                    Slider::new(slider)
                        .text_color(cx.theme().switch_thumb)
                        .accessibility_label(row.title.clone()),
                ),
            )
            .child(
                div()
                    .min_w(px(40.))
                    .text_size(px(12.))
                    .child(row.options[current.min(row.options.len() - 1)].0.clone()),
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
        let g = perch::glass(cx);
        if id == "host.theme" {
            let mut modes = div()
                .flex()
                .items_center()
                .gap_1()
                .rounded(px(10.))
                .p_1()
                .bg(g.chip);
            for (i, (name, value)) in row.options.iter().enumerate() {
                let chosen = row.value == *value;
                let value = value.clone();
                modes = modes.child(
                    Button::new(("panel-mode", i))
                        .ghost()
                        .h(px(28.))
                        .label(name.clone())
                        .when(chosen, |b| b.bg(g.selected).text_color(g.ink))
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.change_center("host.theme".into(), value.clone(), w, cx)
                        })),
                );
            }
            return modes.into_any_element();
        }
        if id == "host.accent_color" {
            let mut colors = div().flex().gap_1().items_center();
            for (i, (name, value)) in row.options.iter().enumerate() {
                let raw = value.as_str().unwrap_or_default();
                let selected = raw.eq_ignore_ascii_case(&text);
                let color: Hsla = if raw == "system" {
                    rgba(platform::host::system_accent()).into()
                } else {
                    rgba(super::super::window_host::parse_hex_rgb(raw).unwrap_or(0x2be4eaff)).into()
                };
                let value = value.clone();
                colors = colors.child(
                    div()
                        .id(("accent-swatch", i))
                        .size(px(27.))
                        .border_2()
                        .rounded_full()
                        .border_color(if selected { color } else { g.ink.opacity(0.) })
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .role(Role::Button)
                        .aria_label(name.clone())
                        .hover(|d| d.bg(g.hover))
                        .child(
                            div()
                                .size(px(19.))
                                .rounded_full()
                                .bg(color)
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(raw == "system", |d| {
                                    d.child(
                                        Icon::new(IconName::Monitor)
                                            .size(px(12.))
                                            .text_color(rgb(0xffffff)),
                                    )
                                }),
                        )
                        .on_click(cx.listener(move |v, _, w, cx| {
                            v.change_center("host.accent_color".into(), value.clone(), w, cx)
                        })),
                );
            }
            return colors.into_any_element();
        }
        match row.kind {
            Kind::Info
                if row.section == "Keyboard shortcuts" && !text.is_empty() && text.len() < 44 =>
            {
                keycaps(&text, cx).into_any_element()
            }
            Kind::Info => div()
                .text_size(px(14.))
                .text_color(cx.theme().muted_foreground)
                .child(text)
                .into_any_element(),
            Kind::Toggle => {
                let toggle = Switch::new(key)
                    .large()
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
            Kind::Choice if row.keywords.ends_with(" @slider") => self.slider(row, window, cx),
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
                            .ghost()
                            .accessibility_label(format!("{} {text}", row.title))
                            .when(recording, |b| {
                                b.bg(g.accent.opacity(0.15))
                                    .text_color(g.accent)
                                    .label(tr("按下组合键…", "Press keys…"))
                            })
                            .when(!recording, |b| {
                                b.child(keycaps(&text, cx)).child(
                                    Icon::new(IconName::Pencil)
                                        .text_color(g.accent)
                                        .size(px(13.)),
                                )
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
                            .icon(if recording {
                                IconName::X
                            } else {
                                IconName::Ban
                            })
                            .tooltip(if recording {
                                tr("取消", "Cancel")
                            } else {
                                tr("禁用", "Disable")
                            })
                            .accessibility_label(if recording {
                                tr("取消", "Cancel")
                            } else {
                                tr("禁用", "Disable")
                            })
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.stop_hotkey_recording(cx);
                                if !recording {
                                    v.change_center(off.clone(), json!("off"), w, cx);
                                }
                            })),
                    )
                    .when_some(
                        row.default
                            .clone()
                            .filter(|value| *value != row.value && !recording),
                        |d, default| {
                            d.child(
                                Button::new(SharedString::from(format!("reset:{reset}")))
                                    .small()
                                    .ghost()
                                    .icon(IconName::RotateCcw)
                                    .tooltip(tr("恢复默认", "Reset"))
                                    .accessibility_label(tr("恢复默认", "Reset"))
                                    .on_click(cx.listener(move |v, _, w, cx| {
                                        v.stop_hotkey_recording(cx);
                                        v.change_center(reset.clone(), default.clone(), w, cx)
                                    })),
                            )
                        },
                    )
                    .into_any_element()
            }
        }
    }

    fn preview(&self, cx: &App) -> Div {
        // A local preview. Never draw on or reconfigure the real island.
        let island = cx.try_global::<perch::IslandPalette>();
        let light = island.is_some_and(|p| p.mode == ThemeMode::Light);
        let [r, g, b] = island.and_then(|p| p.tint).unwrap_or(if light {
            [248, 248, 248]
        } else {
            [28, 28, 30]
        });
        let opacity = self
            .center
            .rows
            .iter()
            .find(|r| r.id == "pp.island.opacity")
            .and_then(|r| r.text().parse::<f32>().ok())
            .unwrap_or(50.)
            / 100.;
        let floating = self
            .center
            .rows
            .iter()
            .any(|r| r.id == "pp.island.shape" && r.text() == "floating");
        let ink = if light { rgb(0x1c1c1e) } else { rgb(0xffffff) };
        let now = chrono::Local::now();
        div()
            .h(px(81.))
            .rounded(px(14.))
            .flex()
            .justify_center()
            .items_start()
            .bg(linear_gradient(
                157.,
                linear_color_stop(rgb(0x42336b), 0.),
                linear_color_stop(rgb(0xa26587), 1.),
            ))
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .justify_center()
                    .h(px(35.))
                    .w(px(184.))
                    .when(floating, |d| d.mt_2().rounded_full())
                    .when(!floating, |d| d.rounded_b(px(16.)))
                    .bg(rgba(u32::from_be_bytes([
                        r,
                        g,
                        b,
                        if island.is_some_and(|p| p.solid) {
                            255
                        } else {
                            (opacity * 255.) as u8
                        },
                    ])))
                    .text_color(ink)
                    .text_size(px(14.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(now.format("%H:%M").to_string())
                    .child(
                        div()
                            .text_color(Hsla::from(ink).opacity(0.68))
                            .font_weight(FontWeight::NORMAL)
                            .child(
                                now.format(if chinese() { "%m月%d日" } else { "%a %d %b" })
                                    .to_string(),
                            ),
                    ),
            )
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
        let glass = perch::glass(cx);
        let bg = cx.theme().background;
        let side = glass.ink.opacity(0.022);
        let card = glass.panel;
        let border = glass.line;
        let muted = glass.muted;
        let active = glass.selected;
        let primary = glass.accent;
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
            .pb_5()
            .gap_4()
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()));
        let mut previous_group = "";
        for (i, (section, items)) in sections.iter().enumerate() {
            let group = match section.as_str() {
                "General" | "Appearance" | "Behaviour" | "Keyboard shortcuts" => {
                    tr("基础", "Basics")
                }
                "Notch" | "Taskbar" | "Tabs" | "Notifications" | "Popups" => tr("桌面", "Desktop"),
                "Cloud sync" | "Data & about" => tr("数据", "Data"),
                _ => tr("工具", "Tools"),
            };
            let first = previous_group != group;
            previous_group = group;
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
                "Notch" => IconName::RectangleHorizontal,
                "Screenshots" => IconName::Scan,
                "Translation" => IconName::Languages,
                "Behaviour" => IconName::SlidersHorizontal,
                "Popups" => IconName::PanelTop,
                "AI" => IconName::Sparkles,
                _ => IconName::Settings,
            };
            // One tracked child per section keeps scroll-to-item stable across filters.
            nav = nav.child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .when(first, |d| {
                        d.child(
                            div()
                                .px_2()
                                .pt_2()
                                .pb_1()
                                .text_size(px(12.))
                                .text_color(muted)
                                .child(group),
                        )
                    })
                    .child(
                        div()
                            .id(("anchor", i))
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded(px(10.))
                            .cursor_pointer()
                            .h(px(32.))
                            .px_2()
                            .text_size(px(14.))
                            .hover(|d| d.bg(glass.hover))
                            .when(selected, |d| d.bg(active).font_weight(FontWeight::SEMIBOLD))
                            .child(
                                Icon::new(icon)
                                    .size(px(15.))
                                    .when(selected, |icon| icon.text_color(primary)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(label(section).to_owned()),
                            )
                            .when(!self.center.query.is_empty(), |d| {
                                d.child(div().text_size(px(12.)).child(items.len().to_string()))
                            })
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.stop_hotkey_recording(cx);
                                v.center.jump = Some(name.clone());
                                cx.notify();
                            })),
                    ),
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
                part = part.child(div().text_size(px(14.)).text_color(primary).child(status));
            }
            if section == "Appearance" && self.center.query.is_empty() {
                part = part.child(self.preview(cx));
            }
            let mut block = div().flex().flex_col().rounded(px(14.)).bg(card).px_4();
            for (index, row) in items.iter().enumerate() {
                let ctrl = self.control(row, window, cx);
                let description = match row.id.as_str() {
                    "host.theme" => tr("选择窗口的明暗外观", "Choose light or dark windows"),
                    "host.accent_color" => tr(
                        "用于选中、开关与高亮",
                        "Used for selection and active controls",
                    ),
                    "host.window_opacity" => tr("调整窗口磨砂透光程度", "Adjust the glass tint"),
                    "host.window_blur" => tr(
                        "让桌面颜色透过窗口",
                        "Show desktop colors through the glass",
                    ),
                    "host.follow_island" => tr("与顶部刘海配色同步", "Use the notch palette"),
                    _ => row.description.as_str(),
                };
                let update_status = (row.id == "pp.general.updates")
                    .then(|| update_action(&self.center.rows))
                    .flatten()
                    .map(|action| action.description.clone())
                    .filter(|text| !text.trim_end().ends_with('·') && !text.is_empty());
                block = block.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .min_h(px(48.))
                        .py_2()
                        .when(index > 0, |d| d.border_t_1().border_color(border))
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
                                        .text_size(px(14.))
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
                                    d.child(
                                        div().text_size(px(12.)).text_color(muted).child(status),
                                    )
                                })
                                .when(!description.is_empty(), |d| {
                                    d.child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(muted)
                                            .child(description.to_owned()),
                                    )
                                }),
                        )
                        .child(ctrl),
                );
            }
            body = body.child(part.child(block));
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
                            v.center.search.update(cx, |s, cx| s.replace_all("", w, cx))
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
            .rounded(px(20.))
            .overflow_hidden()
            .bg(bg)
            .text_color(cx.theme().foreground)
            .capture_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                let k = &e.keystroke;
                if k.key == "escape" {
                    if v.recording_hotkey.is_some() {
                        v.stop_hotkey_recording(cx);
                    } else if !v.center.query.is_empty() {
                        v.center.search.update(cx, |s, cx| s.replace_all("", w, cx));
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
                    .w(px(200.))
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
                            .h(px(36.))
                            .px_2()
                            .window_control_area(WindowControlArea::Drag)
                            .child(
                                div()
                                    .rounded_full()
                                    .bg(glass.chip)
                                    .w(px(24.))
                                    .h(px(16.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(div().rounded_full().bg(primary).w(px(10.)).h(px(4.))),
                            )
                            .child(div().font_weight(FontWeight::SEMIBOLD).child("PixelPerch")),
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
                            .h(px(50.))
                            .pl_6()
                            .pr_3()
                            .flex_shrink_0()
                            .child(
                                div()
                                    .w(px(268.))
                                    .child(perch::search(&self.center.search, cx)),
                            )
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
                            .h(px(32.))
                            .text_color(muted)
                            .flex_shrink_0()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(12.))
                                    .child(status),
                            )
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
