use crate::{app, dictionary};
use gpui_kit::assets::IconName;
use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::empty::{Empty, EmptyDescription, EmptyHeader};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

pub struct DictionaryPanel {
    input: Entity<InputState>,
    _input: Subscription,
    results: Vec<dictionary::Entry>,
    selected: usize,
    history: Vec<String>,
    show_history: bool,
    search: Option<Task<()>>,
    operation: Option<Task<()>>,
    notice: Option<String>,
}

impl DictionaryPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::tr("单词或短语", "Word or phrase"))
        });
        let subscription =
            cx.subscribe_in(&input, window, |view, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) && view.operation.is_none() {
                    view.lookup(window, cx);
                }
            });
        Self {
            input,
            _input: subscription,
            results: Vec::new(),
            selected: 0,
            history: Vec::new(),
            show_history: false,
            search: None,
            operation: None,
            notice: None,
        }
    }

    pub fn show(&mut self, text: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| {
            if let Some(text) = &text {
                input.set_value(text.clone(), window, cx);
            }
            input.focus(window, cx);
        });
        if text.is_some() && self.operation.is_none() {
            self.lookup(window, cx);
        }
    }

    fn lookup(&mut self, window: &Window, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().to_string();
        self.notice = None;
        self.results.clear();
        self.show_history = false;
        if query.trim().is_empty() {
            self.search = None;
            cx.notify();
            return;
        }
        let job = cx.background_spawn(async move {
            let data = crate::storage::data_directory()?;
            let found = dictionary::find(&dictionary::path(&data), &query)?;
            if let Some(entry) = found.first() {
                dictionary::remember(&data, &entry.word)?;
            }
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>((found, dictionary::history(&data)?))
        });
        self.search = Some(cx.spawn_in(window, async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |view, cx| {
                view.search = None;
                match result {
                    Ok((results, history)) => {
                        view.notice = results.is_empty().then(|| {
                            crate::i18n::tr("没有匹配条目", "No matching entries").to_owned()
                        });
                        view.results = results;
                        view.selected = 0;
                        view.history = history;
                    }
                    Err(error) => view.notice = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn import(&mut self, cx: &mut Context<Self>) {
        self.search = None;
        let picker = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(
                crate::i18n::tr(
                    "选择 ECDICT ZIP 或 SQLite 数据库",
                    "Select an ECDICT ZIP or SQLite database",
                )
                .into(),
            ),
        });
        self.operation = Some(cx.spawn(async move |view, cx| {
            let result = async {
                let path = picker.await??.and_then(|paths| paths.into_iter().next());
                if let Some(path) = path {
                    cx.background_spawn(async move {
                        dictionary::import(&crate::storage::data_directory()?, &path)
                    })
                    .await?;
                    return Ok::<_, Box<dyn std::error::Error + Send + Sync>>(true);
                }
                Ok(false)
            }
            .await;
            let _ = view.update(cx, |view, cx| {
                view.operation = None;
                match result {
                    Ok(true) => {
                        view.results.clear();
                        view.notice =
                            Some(crate::i18n::tr("词典已导入", "Dictionary imported").to_owned());
                    }
                    Ok(false) => {}
                    Err(error) => view.notice = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn reload_history(&mut self, remove: Option<Option<String>>, cx: &mut Context<Self>) {
        let job = cx.background_spawn(async move {
            let data = crate::storage::data_directory()?;
            if let Some(word) = remove {
                dictionary::remove_history(&data, word.as_deref())?;
            }
            dictionary::history(&data)
        });
        self.operation = Some(cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |view, cx| {
                view.operation = None;
                match result {
                    Ok(history) => view.history = history,
                    Err(error) => view.notice = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for DictionaryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::i18n::refresh_placeholder!(
            self.input,
            crate::i18n::tr("单词或短语", "Word or phrase"),
            window,
            cx
        );

        let busy = self.operation.is_some() || self.search.is_some();
        let selected = self.results.get(self.selected);
        div()
            .size_full()
            .bg(cx.theme().background)
            .flex()
            .flex_col()
            .child(
                app::chrome::secondary_header(
                    IconName::Search,
                    crate::i18n::tr("离线词典", "Offline dictionary"),
                    cx,
                )
                .child(
                    div()
                        .flex()
                        .gap_1()
                        .child(
                            Button::new("dictionary-import")
                                .icon(IconName::Upload)
                                .ghost()
                                .disabled(busy)
                                .tooltip(crate::i18n::tr("导入词典", "Import dictionary"))
                                .accessibility_label(crate::i18n::tr(
                                    "导入词典",
                                    "Import dictionary",
                                ))
                                .on_click(cx.listener(|view, _, _, cx| view.import(cx))),
                        )
                        .child(
                            Button::new("dictionary-history")
                                .icon(IconName::Clock)
                                .ghost()
                                .toggled(self.show_history)
                                .disabled(busy)
                                .tooltip(crate::i18n::tr("查词历史", "Lookup history"))
                                .accessibility_label(crate::i18n::tr("查词历史", "Lookup history"))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.show_history = !view.show_history;
                                    if view.show_history {
                                        view.reload_history(None, cx);
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(app::chrome::window_caption_controls(
                            "dictionary-win",
                            window,
                            false,
                        ))
                        .child(
                            Button::new("dictionary-close")
                                .icon(IconName::X)
                                .ghost()
                                .tooltip(crate::i18n::tr("关闭", "Close"))
                                .accessibility_label(crate::i18n::tr("关闭", "Close"))
                                .on_click(|_, window, cx| app::dismiss(window, cx, true)),
                        ),
                ),
            )
            .child(
                div()
                    .px_4()
                    .pt_3()
                    .pb_2()
                    .flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(crate::field_style::hover(&self.input, Input::new(&self.input).disabled(self.operation.is_some()))),
                    )
                    .child(
                        Button::new("dictionary-lookup")
                            .primary()
                            .label(crate::i18n::tr("查词", "Look up"))
                            .disabled(self.operation.is_some())
                            .on_click(cx.listener(|view, _, window, cx| view.lookup(window, cx))),
                    ),
            )
            .when(self.show_history, |pane| {
                pane.child(
                    div()
                        .id("dictionary-history-list")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .when(!self.history.is_empty(), |body| {
                            body.child(
                                Button::new("clear-dictionary-history")
                                    .label(crate::i18n::tr("清空历史", "Clear history"))
                                    .ghost()
                                    .disabled(busy)
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.reload_history(Some(None), cx)
                                    })),
                            )
                        })
                        .when(self.history.is_empty(), |body| {
                            body.child(
                                div()
                                    .id("dictionary-history-empty")
                                    .role(Role::Status)
                                    .aria_label(crate::i18n::tr(
                                        "没有查词历史",
                                        "No lookup history",
                                    ))
                                    .child(Empty::new().header(EmptyHeader::new().description(
                                        EmptyDescription::new().child(crate::i18n::tr(
                                            "没有查词历史",
                                            "No lookup history",
                                        )),
                                    ))),
                            )
                        })
                        .children(self.history.iter().enumerate().map(|(index, word)| {
                            let lookup = word.clone();
                            let remove = word.clone();
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    Button::new(("lookup-history-word", index))
                                        .label(word.clone())
                                        .ghost()
                                        .disabled(busy)
                                        .on_click(cx.listener(move |view, _, window, cx| {
                                            view.show(Some(lookup.clone()), window, cx)
                                        })),
                                )
                                .child(
                                    Button::new(("remove-history-word", index))
                                        .icon(IconName::Trash)
                                        .ghost()
                                        .tooltip(crate::i18n::tr(
                                            "从历史中移除",
                                            "Remove from history",
                                        ))
                                        .accessibility_label(crate::i18n::tr(
                                            "从历史中移除",
                                            "Remove from history",
                                        ))
                                        .disabled(busy)
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.reload_history(Some(Some(remove.clone())), cx)
                                        })),
                                )
                        })),
                )
            })
            .when(!self.show_history, |pane| {
                pane.child(
                    div()
                        .flex()
                        .flex_1()
                        .min_h_0()
                        .border_t_1()
                        .border_color(cx.theme().border)
                        .child(
                            div()
                                .id("dictionary-list")
                                .w(px(180.))
                                .flex_shrink_0()
                                .bg(cx.theme().sidebar)
                                .border_r_1()
                                .border_color(cx.theme().border)
                                .p_2()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .overflow_y_scroll()
                                .children(self.results.iter().enumerate().map(|(index, entry)| {
                                    let is_selected = index == self.selected;
                                    Button::new(("dictionary-result", index))
                                        .small()
                                        .when(is_selected, |button| button.primary())
                                        .when(!is_selected, |button| button.ghost())
                                        .child(
                                            div()
                                                .w_full()
                                                .flex()
                                                .items_center()
                                                .truncate()
                                                .child(entry.word.clone()),
                                        )
                                        .on_click(cx.listener(move |view, _, _, cx| {
                                            view.selected = index;
                                            cx.notify();
                                        }))
                                })),
                        )
                        .when_some(selected, |body, entry| {
                            let copy = entry.translation.clone();
                            body.child(
                                div()
                                    .id("dictionary-entry")
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_y_scroll()
                                    .flex()
                                    .flex_col()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(div().truncate().child(entry.word.clone()))
                                            .child(
                                                Button::new("copy-entry")
                                                    .icon(IconName::Copy)
                                                    .ghost()
                                                    .tooltip(crate::i18n::tr(
                                                        "复制释义",
                                                        "Copy definition",
                                                    ))
                                                    .accessibility_label(crate::i18n::tr(
                                                        "复制释义",
                                                        "Copy definition",
                                                    ))
                                                    .on_click(move |_, _, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(copy.clone()),
                                                        )
                                                    }),
                                            ),
                                    )
                                    .when(!entry.phonetic.is_empty(), |entry_view| {
                                        entry_view
                                            .child(div().text_sm().child(entry.phonetic.clone()))
                                    })
                                    .when(!entry.translation.is_empty(), |entry_view| {
                                        entry_view.child(entry.translation.clone())
                                    })
                                    .when(!entry.definition.is_empty(), |entry_view| {
                                        entry_view.child(entry.definition.clone())
                                    }),
                            )
                        }),
                )
            })
            .when(self.search.is_some(), |pane| {
                pane.child(
                    div()
                        .text_sm()
                        .child(crate::i18n::tr("正在查词", "Looking up")),
                )
            })
            .when_some(self.notice.clone(), |pane, notice| {
                pane.child(
                    div()
                        .id("dictionary-status")
                        .role(Role::Status)
                        .aria_label(notice.clone())
                        .text_sm()
                        .child(notice),
                )
            })
    }
}
