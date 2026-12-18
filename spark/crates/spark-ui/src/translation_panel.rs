use crate::{app, i18n::tr, settings::TranslationTarget, translation};
use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{ActiveTheme, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

pub struct TranslationPanel {
    input: Entity<InputState>,
    _input: Subscription,
    target: TranslationTarget,
    query: String,
    result: Option<Result<String, &'static str>>,
    search: Option<Task<()>>,
}

impl TranslationPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(tr("输入要翻译的文本", "Enter text to translate"))
        });
        let subscription =
            cx.subscribe_in(&input, window, |view, input, event: &InputEvent, _, cx| {
                match event {
                    InputEvent::Change => {
                        // set_value may emit Change after a launcher request has started.
                        if input.read(cx).value().trim() != view.query {
                            view.reset();
                        }
                        cx.notify();
                    }
                    InputEvent::PressEnter { .. } => view.lookup(cx),
                    _ => {}
                }
            });
        Self {
            input,
            _input: subscription,
            target: TranslationTarget::Auto,
            query: String::new(),
            result: None,
            search: None,
        }
    }

    pub fn show(&mut self, text: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let settings = app::host_settings(cx);
        if text.is_some() || self.target != settings.translation_target {
            self.reset();
            self.target = settings.translation_target;
        }
        self.input.update(cx, |input, cx| {
            if let Some(value) = &text {
                input.set_value(value.clone(), window, cx);
            }
            input.focus(window, cx);
        });
        if text.is_some() && settings.translate_from_launcher {
            self.lookup(cx);
        }
        cx.notify();
    }

    fn reset(&mut self) {
        self.search = None;
        self.query.clear();
        self.result = None;
    }

    fn language(&self, cx: &App) -> &'static str {
        match self.target {
            TranslationTarget::Auto => translation::target(&self.input.read(cx).value()),
            TranslationTarget::English => "en",
            TranslationTarget::Chinese => "zh-CN",
        }
    }

    fn lookup(&mut self, cx: &mut Context<Self>) {
        if !translation::configured() {
            return;
        }
        let query = self.input.read(cx).value().trim().to_owned();
        if query.is_empty() || (self.search.is_some() && self.query == query) {
            return;
        }
        self.reset();
        self.query = query.clone();
        let to = self.language(cx);
        let job = cx.background_spawn(async move { translation::lookup(&query, to).await });
        self.search = Some(cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |v, cx| {
                v.search = None;
                v.result = Some(result);
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for TranslationPanel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let to = self.language(cx);
        let busy = self.search.is_some();
        let configured = translation::configured();
        let muted = cx.theme().muted_foreground;
        div()
            .size_full()
            .bg(if cx.theme().is_dark() {
                rgb(0x141416)
            } else {
                rgb(0xfafafa)
            })
            .text_color(cx.theme().foreground)
            .flex()
            .flex_col()
            .p_4()
            .gap_3()
            .child(
                div()
                    .flex()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(crate::field_style::hover(
                        &self.input,
                        Input::new(&self.input).cleanable(true),
                    )))
                    .child(
                        Button::new("translate")
                            .primary()
                            .label(tr("翻译", "Translate"))
                            .disabled(
                                busy || !configured
                                    || self.input.read(cx).value().trim().is_empty(),
                            )
                            .on_click(cx.listener(|v, _, _, cx| v.lookup(cx))),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().text_color(muted).child(if to == "en" {
                        tr("自动检测 → 英语", "Detect → English")
                    } else {
                        tr("自动检测 → 中文", "Detect → Chinese")
                    }))
                    .child(
                        Button::new("swap-language")
                            .small()
                            .ghost()
                            .label(tr("切换语言 ⇄", "Switch language ⇄"))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.target = if v.language(cx) == "en" {
                                    TranslationTarget::Chinese
                                } else {
                                    TranslationTarget::English
                                };
                                v.reset();
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .id("translation-result")
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .pt_3()
                    .overflow_y_scroll()
                    .when(!configured, |d| {
                        d.child(tr(
                            "请先配置 Google 翻译 API Key",
                            "Configure your Google Translation API key",
                        ))
                    })
                    .when(configured && busy, |d| {
                        d.child(tr("正在翻译…", "Translating…"))
                    })
                    .when(configured, |d| match &self.result {
                        Some(Ok(text)) => d.child(div().text_lg().child(text.clone())),
                        Some(Err(error)) => d.child(*error),
                        None => d,
                    }),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(div().text_xs().text_color(muted).child("Google Translate"))
                    .when(!configured || matches!(self.result, Some(Err(_))), |d| {
                        d.child(
                            Button::new("configure")
                                .small()
                                .label(tr("前往设置", "Open settings"))
                                .on_click(|_, _, cx| app::open_translation_settings(cx)),
                        )
                    })
                    .when_some(
                        self.result.as_ref().and_then(|r| r.as_ref().ok()).cloned(),
                        |d, text| {
                            d.child(
                                Button::new("copy")
                                    .small()
                                    .label(tr("复制译文", "Copy translation"))
                                    .on_click(move |_, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            text.clone(),
                                        ))
                                    }),
                            )
                        },
                    ),
            )
    }
}
