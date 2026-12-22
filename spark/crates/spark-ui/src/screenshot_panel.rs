use crate::{
    app, clipboard, ocr, ocr_history, ocr_preview::OcrPreview, platform, screenshots, storage,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::Disableable;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::empty::{Empty, EmptyDescription, EmptyHeader};
use gpui_kit::component::input::{Textarea, TextareaState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::spinner::Spinner;
use gpui_kit::component::{ActiveTheme, Icon, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

enum HistoryAction {
    List,
    Archive(Arc<ocr::Recognition>),
    Open(i64),
    Revise(i64, String, String),
    Delete(i64),
}

enum HistoryUpdate {
    List(Vec<ocr_history::Entry>),
    Saved(ocr_history::Saved),
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum ScreenshotFilter {
    #[default]
    All,
    Editable,
    Pinned,
}

pub struct ScreenshotPanel {
    history: Vec<screenshots::Image>,
    filter: ScreenshotFilter,
    capture: Option<Task<()>>,
    cancel_capture: Option<Arc<AtomicBool>>,
    pin_watcher: Option<Task<()>>,
    load: Option<Task<()>>,
    operation: Option<Task<()>>,
    selected: usize,
    error: Option<String>,
    recognition: Option<Arc<ocr::Recognition>>,
    recognizing: Option<Task<()>>,
    recognized_text: Entity<TextareaState>,
    ocr_preview: OcrPreview,
    ocr_history: Option<Vec<ocr_history::Entry>>,
    archived: Option<(i64, Vec<String>)>,
    correcting: bool,
    _close_shortcut: Subscription,
}

impl ScreenshotPanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let window_id = window.window_handle().window_id();
        let panel = cx.weak_entity();
        let close_shortcut = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() != window_id
                || event
                    .context_stack
                    .iter()
                    .any(|context| context.contains("PopupMenu"))
            {
                return;
            }
            let key = &event.keystroke;
            let plain = !key.modifiers.control
                && !key.modifiers.alt
                && !key.modifiers.platform
                && !key.modifiers.shift;
            let ctrl_only = key.modifiers.control
                && !key.modifiers.alt
                && !key.modifiers.platform
                && !key.modifiers.shift;
            if (key.key == "escape" && plain) || (key.key == "w" && ctrl_only) {
                app::dismiss(window, cx, true);
                window.prevent_default();
                cx.stop_propagation();
                return;
            }
            let handled = panel
                .update(cx, |this, cx| {
                    if this.correcting
                        || this.ocr_history.is_some()
                        || this.operation.is_some()
                        || this.capture.is_some()
                    {
                        return false;
                    }
                    let visible = this.filtered_indices();
                    match key.key.as_str() {
                        "up" | "down" if plain && !visible.is_empty() => {
                            let pos = visible
                                .iter()
                                .position(|&i| i == this.selected)
                                .unwrap_or(0);
                            let next_pos = if key.key == "down" {
                                (pos + 1).min(visible.len() - 1)
                            } else {
                                pos.saturating_sub(1)
                            };
                            this.select_index(visible[next_pos], cx);
                            true
                        }
                        "enter" if plain => {
                            if let Some(image) = this.selected_image() {
                                this.copy(image.path.clone(), window, cx);
                                true
                            } else {
                                false
                            }
                        }
                        "s" if ctrl_only => {
                            if let Some(image) = this.selected_image() {
                                this.save(image.path.clone(), cx);
                                true
                            } else {
                                false
                            }
                        }
                        _ => false,
                    }
                })
                .unwrap_or(false);
            if handled {
                window.prevent_default();
                cx.stop_propagation();
            }
        });
        Self {
            history: Vec::new(),
            filter: ScreenshotFilter::All,
            capture: None,
            cancel_capture: None,
            pin_watcher: None,
            load: None,
            operation: None,
            selected: 0,
            error: None,
            recognition: None,
            recognizing: None,
            recognized_text: cx.new(|cx| TextareaState::new(window, cx)),
            ocr_preview: OcrPreview::default(),
            ocr_history: None,
            archived: None,
            correcting: false,
            _close_shortcut: close_shortcut,
        }
    }

    fn filtered_indices(&self) -> Vec<usize> {
        self.history
            .iter()
            .enumerate()
            .filter(|(_, image)| match self.filter {
                ScreenshotFilter::All => true,
                ScreenshotFilter::Editable => image.editable,
                ScreenshotFilter::Pinned => image.pinned,
            })
            .map(|(index, _)| index)
            .collect()
    }

    fn selected_image(&self) -> Option<&screenshots::Image> {
        let visible = self.filtered_indices();
        if visible.contains(&self.selected) {
            self.history.get(self.selected)
        } else {
            visible.first().and_then(|&index| self.history.get(index))
        }
    }

    fn select_index(&mut self, index: usize, cx: &mut Context<Self>) {
        if self.selected != index {
            self.selected = index;
            self.clear_ocr_state();
            cx.notify();
        }
    }

    fn clear_ocr_state(&mut self) {
        self.recognizing = None;
        self.recognition = None;
        self.archived = None;
        self.correcting = false;
        self.ocr_preview = OcrPreview::default();
        self.error = None;
    }

    fn set_filter(&mut self, filter: ScreenshotFilter, cx: &mut Context<Self>) {
        if self.filter == filter {
            return;
        }
        self.filter = filter;
        let visible = self.filtered_indices();
        if !visible.contains(&self.selected) {
            if let Some(&first) = visible.first() {
                self.selected = first;
            }
            self.clear_ocr_state();
        }
        cx.notify();
    }

    pub fn recognize(&mut self, path: PathBuf, window: &Window, cx: &mut Context<Self>) {
        if !app::host_settings(cx).module_enabled(crate::settings::ModuleId::Screenshots) {
            self.error = Some(crate::i18n::tr("截图模块已停用", "Screenshots are disabled").into());
            cx.notify();
            return;
        }
        if self.operation.is_some() || self.capture.is_some() {
            return;
        }
        self.recognition = None;
        self.archived = None;
        self.ocr_history = None;
        self.correcting = false;
        self.ocr_preview = OcrPreview::default();
        self.error = None;
        let job = cx.background_spawn(async move { ocr::from_path(&path).await });
        self.recognizing = Some(cx.spawn_in(window, async move |view, cx| {
            let result = job.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.recognizing = None;
                    match result {
                        Ok(recognition) => {
                            view.recognized_text.update(cx, |text, cx| {
                                text.set_value(recognition.text(), window, cx);
                            });
                            view.recognition = Some(Arc::new(recognition));
                        }
                        Err(error) => view.error = Some(error.to_string()),
                    }
                    cx.notify();
                });
            });
        }));
        cx.notify();
    }

    fn history_action(&mut self, action: HistoryAction, window: &Window, cx: &mut Context<Self>) {
        self.error = None;
        let job = cx.background_spawn(async move {
            let data = crate::storage::data_directory()?;
            match action {
                HistoryAction::List => Ok(HistoryUpdate::List(ocr_history::list(&data)?)),
                HistoryAction::Archive(original) => {
                    let id = ocr_history::archive(&data, &original)?;
                    Ok(HistoryUpdate::Saved(ocr_history::load(&data, id)?))
                }
                HistoryAction::Open(id) => Ok(HistoryUpdate::Saved(ocr_history::load(&data, id)?)),
                HistoryAction::Revise(id, text, original) => {
                    ocr_history::revise(&data, id, &text, &original)?;
                    Ok(HistoryUpdate::Saved(ocr_history::load(&data, id)?))
                }
                HistoryAction::Delete(id) => {
                    ocr_history::remove(&data, id)?;
                    Ok(HistoryUpdate::List(ocr_history::list(&data)?))
                }
            }
        });
        self.operation = Some(cx.spawn_in(window, async move |view, cx| {
            let update: crate::storage::Result<HistoryUpdate> = job.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.operation = None;
                    match update {
                        Ok(HistoryUpdate::List(entries)) => {
                            view.recognition = None;
                            view.archived = None;
                            view.ocr_history = Some(entries);
                        }
                        Ok(HistoryUpdate::Saved(saved)) => {
                            let text = saved
                                .revisions
                                .first()
                                .cloned()
                                .unwrap_or_else(|| saved.original.text());
                            view.recognized_text
                                .update(cx, |editor, cx| editor.set_value(text, window, cx));
                            if view.archived.as_ref().map(|(id, _)| *id) != Some(saved.id) {
                                view.ocr_preview = OcrPreview::default();
                            }
                            view.recognition = Some(Arc::new(saved.original));
                            view.archived = Some((saved.id, saved.revisions));
                            view.correcting = false;
                        }
                        Err(error) => view.error = Some(error.to_string()),
                    }
                    cx.notify();
                });
            });
        }));
        cx.notify();
    }

    fn choose_ocr_file(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.error = None;
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(crate::i18n::tr("打开图片进行 OCR", "Open an image for OCR").into()),
        });
        self.operation = Some(cx.spawn_in(window, async move |view, cx| {
            let selection = pick
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| {
                    result
                        .map(|paths| paths.and_then(|paths| paths.into_iter().next()))
                        .map_err(|error| error.to_string())
                });
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.operation = None;
                    match selection {
                        Ok(Some(path)) => view.recognize(path, window, cx),
                        Ok(None) => {}
                        Err(error) => view.error = Some(error),
                    }
                    cx.notify();
                });
            });
        }));
        cx.notify();
    }

    fn transfer_ocr_backup(&mut self, restore: bool, cx: &mut Context<Self>) {
        self.error = None;
        let open = restore.then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                files: true,
                directories: false,
                multiple: false,
                prompt: Some(
                    crate::i18n::tr("从备份恢复 OCR 历史", "Restore OCR history from a backup")
                        .into(),
                ),
            })
        });
        let save = (!restore)
            .then(|| cx.prompt_for_new_path(Path::new(""), Some("Pane OCR History.sqlite3")));
        self.operation = Some(cx.spawn(async move |view, cx| {
            let transfer = async {
                let target = if let Some(open) = open {
                    open.await??.and_then(|paths| paths.into_iter().next())
                } else if let Some(save) = save {
                    save.await??
                } else {
                    None
                };
                let Some(target) = target else {
                    return Ok(None);
                };
                cx.background_spawn(async move {
                    let data = crate::storage::data_directory()?;
                    if restore {
                        ocr_history::restore(&data, &target)?;
                        Ok(Some(ocr_history::list(&data)?))
                    } else {
                        ocr_history::backup(&data, &target)?;
                        Ok(None)
                    }
                })
                .await
            };
            let result: crate::storage::Result<Option<Vec<ocr_history::Entry>>> = transfer.await;
            let _ = view.update(cx, |view, cx| {
                view.operation = None;
                match result {
                    Ok(Some(entries)) => view.ocr_history = Some(entries),
                    Ok(None) => {}
                    Err(error) => view.error = Some(error.to_string()),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn copy(&mut self, path: std::path::PathBuf, window: &Window, cx: &mut Context<Self>) {
        self.error = None;
        let job = cx.background_spawn(async move {
            platform::clipboard::prepare(clipboard::Content::Image(std::fs::read(path)?))
        });
        self.operation = Some(cx.spawn_in(window, async move |view, cx| {
            let result = job.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.error = result
                        .and_then(|image| platform::clipboard::write(window, image))
                        .err()
                        .map(|error| error.to_string());
                    view.operation = None;
                    cx.notify();
                });
            });
        }));
        cx.notify();
    }

    fn save(&mut self, source: std::path::PathBuf, cx: &mut Context<Self>) {
        self.error = None;
        let pick = cx.prompt_for_new_path(Path::new(""), Some("Screenshot.png"));
        self.operation = Some(cx.spawn(async move |view, cx| {
            let result = async {
                if let Some(target) = pick
                    .await
                    .map_err(|error| error.to_string())?
                    .map_err(|error| error.to_string())?
                {
                    if !target
                        .extension()
                        .is_some_and(|extension| extension.eq_ignore_ascii_case("png"))
                    {
                        return Err(
                            crate::i18n::tr("请使用 .png 文件名", "Use a .png file name")
                                .to_owned(),
                        );
                    }
                    cx.background_spawn(async move {
                        storage::write_atomic(&target, &std::fs::read(source)?)
                    })
                    .await
                    .map_err(|error| error.to_string())?;
                }
                Ok::<_, String>(())
            }
            .await;
            let _ = view.update(cx, |view, cx| {
                view.error = result.err();
                view.operation = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn remove(&mut self, id: String, cx: &mut Context<Self>) {
        self.error = None;
        let removed = id.clone();
        let job = cx.background_spawn(async move {
            screenshots::remove(&crate::storage::data_directory()?, &removed)
        });
        self.operation = Some(cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(()) => app::screenshot_cards::close(&id, cx),
                    Err(error) => view.error = Some(error.to_string()),
                }
                view.operation = None;
                view.reload(cx);
            });
        }));
        cx.notify();
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        let job =
            cx.background_spawn(async { screenshots::history(&crate::storage::data_directory()?) });
        self.load = Some(cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |view, cx| {
                match result {
                    Ok(history) => {
                        view.history = history;
                        view.selected = 0;
                    }
                    Err(error) => view.error = Some(error.to_string()),
                }
                view.load = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub(crate) fn stop(&mut self, cx: &mut Context<Self>) {
        if let Some(cancel) = &self.cancel_capture {
            cancel.store(true, Ordering::Release);
        }
        self.recognizing = None;
        cx.notify();
    }

    pub fn capture(&mut self, editing: Option<String>, window: &Window, cx: &mut Context<Self>) {
        if !app::host_settings(cx).module_enabled(crate::settings::ModuleId::Screenshots) {
            self.error = Some(crate::i18n::tr("截图模块已停用", "Screenshots are disabled").into());
            cx.notify();
            return;
        }
        if self.capture.is_some() || self.recognizing.is_some() || self.operation.is_some() {
            return;
        }
        let restore_on_cancel = platform::visible(window);
        let (offers, requests) = async_channel::bounded(1);
        let timer = cx.background_executor().clone();
        let cancel = Arc::new(AtomicBool::new(false));
        self.cancel_capture = Some(cancel.clone());
        let engine = screenshots::checkout(cx);
        let job = cx.background_spawn(async move {
            screenshots::Session::start(crate::storage::data_directory()?, editing, engine).await?
                .finish(timer, offers, cancel)
                .await
        });
        self.error = None;
        self.pin_watcher = Some(cx.spawn(async move |view, cx| {
            while let Ok(request) = requests.recv().await {
                let _ = view.update(cx, |view, cx| match request {
                    screenshots::PinOffer::Show(image, bounds, response) => {
                        let result = if app::host_settings(cx)
                            .module_enabled(crate::settings::ModuleId::Screenshots)
                        {
                            app::screenshot_cards::show(image, bounds, cx)
                        } else {
                            Err(
                                crate::i18n::tr("截图模块已停用", "Screenshots are disabled")
                                    .into(),
                            )
                        };
                        let _ = response.try_send(result);
                    }
                    screenshots::PinOffer::Close(id) => app::screenshot_cards::close(&id, cx),
                    screenshots::PinOffer::Rejected(error) => {
                        view.error = Some(error);
                        cx.notify();
                    }
                });
            }
        }));
        self.capture = Some(cx.spawn_in(window, async move |view, cx| {
            let result = job.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.capture = None;
                    view.cancel_capture = None;
                    view.pin_watcher = None;
                    let enabled = app::host_settings(cx)
                        .module_enabled(crate::settings::ModuleId::Screenshots);
                    match result {
                        Ok(Some(capture)) => {
                            let image = capture.image;
                            if let Some(index) =
                                view.history.iter().position(|entry| entry.id == image.id)
                            {
                                view.history[index] = image.clone();
                                view.selected = index;
                            } else {
                                view.history.insert(0, image.clone());
                                view.selected = 0;
                            }
                            if image.editable {
                                app::screenshot_cards::update(&image, cx);
                            }
                            if capture.recognize && enabled {
                                app::show_screenshot_window(window, cx);
                                view.recognize(image.path, window, cx);
                            }
                            let cleanup = cx.background_spawn(async {
                                screenshots::trim_unpinned(&crate::storage::data_directory()?)
                            });
                            cx.spawn(async move |view, cx| {
                                let result = cleanup.await;
                                let _ = view.update(cx, |view, cx| {
                                    if let Err(error) = result {
                                        view.error = Some(error.to_string());
                                    }
                                    view.reload(cx);
                                });
                            })
                            .detach();
                            cx.notify();
                            return;
                        }
                        Ok(None) => {
                            if restore_on_cancel && enabled {
                                app::show_screenshot_window(window, cx);
                            }
                        }
                        Err(error) => {
                            view.error = Some(error.to_string());
                            if enabled {
                                app::show_screenshot_window(window, cx);
                            }
                        }
                    }
                    cx.notify();
                });
            });
        }));
        app::dismiss(window, cx, true);
        cx.notify();
    }
}

impl Render for ScreenshotPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let busy = self.operation.is_some() || self.capture.is_some();
        if self.ocr_history.is_some() && self.recognition.is_none() && self.recognizing.is_none() {
            return self.ocr_history_view(window, cx, busy).into_any_element();
        }
        if self.ocr_history.is_some() && (self.recognizing.is_some() || self.recognition.is_some()) {
            return self.recognition_view(window, cx, busy).into_any_element();
        }
        self.history_view(window, cx, busy).into_any_element()
    }
}

impl ScreenshotPanel {
    fn compact_header(
        &self,
        in_ocr_archive: bool,
        window: &Window,
        cx: &mut Context<Self>,
        busy: bool,
    ) -> Div {
        let (title_bar, border, primary, foreground, tab_bar) = {
            let t = cx.theme();
            (t.title_bar, t.border, t.primary, t.foreground, t.tab_bar)
        };
        div()
            .h(px(44.))
            .flex_shrink_0()
            .bg(title_bar)
            .pl(px(12.))
            .pr(px(4.))
            .border_b_1()
            .border_color(border)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .flex()
                    .items_center()
                    .gap_2()
                    .window_control_area(WindowControlArea::Drag)
                    .child(Icon::new(IconName::Camera).size(px(16.)).text_color(primary))
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(foreground)
                            .whitespace_nowrap()
                            .child(crate::i18n::tr("截图历史", "Screenshots")),
                    )
                    .child(
                        div()
                            .occlude()
                            .p(px(2.))
                            .rounded(px(6.))
                            .bg(tab_bar)
                            .border_1()
                            .border_color(border)
                            .flex()
                            .items_center()
                            .gap(px(2.))
                            .child(
                                Button::new("tab-screenshots")
                                    .xsmall()
                                    .label(crate::i18n::tr("截图", "Captures"))
                                    .when(!in_ocr_archive, |b| b.primary())
                                    .when(in_ocr_archive, |b| b.ghost())
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ocr_history = None;
                                        this.clear_ocr_state();
                                        this.reload(cx);
                                    })),
                            )
                            .child(
                                Button::new("ocr-history")
                                    .xsmall()
                                    .label(crate::i18n::tr("OCR 归档", "OCR Archive"))
                                    .when(in_ocr_archive, |b| b.primary())
                                    .when(!in_ocr_archive, |b| b.ghost())
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.history_action(HistoryAction::List, window, cx);
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .flex_shrink_0()
                    .child(
                        Button::new("capture")
                            .primary()
                            .xsmall()
                            .icon(IconName::Camera)
                            .label(if self.capture.is_some() {
                                crate::i18n::tr("取消", "Cancel")
                            } else {
                                crate::i18n::tr("新建截图", "Capture")
                            })
                            .tooltip(if self.capture.is_some() {
                                crate::i18n::tr("取消截图", "Cancel capture")
                            } else {
                                crate::i18n::tr("新建截图", "New screenshot")
                            })
                            .accessibility_label(if self.capture.is_some() {
                                crate::i18n::tr("取消截图", "Cancel capture")
                            } else {
                                crate::i18n::tr("新建截图", "New screenshot")
                            })
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.capture.is_some() {
                                    if let Some(cancel) = &this.cancel_capture {
                                        cancel.store(true, Ordering::Release);
                                    }
                                    cx.notify();
                                } else {
                                    this.capture(None, window, cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("ocr-file")
                            .icon(IconName::FolderOpen)
                            .ghost()
                            .xsmall()
                            .tooltip(crate::i18n::tr(
                                "导入图片识字",
                                "Recognize text in an image file",
                            ))
                            .accessibility_label(crate::i18n::tr(
                                "导入图片识字",
                                "Recognize text in an image file",
                            ))
                            .disabled(busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.choose_ocr_file(window, cx)
                            })),
                    )
                    .child(div().w(px(1.)).h(px(14.)).mx(px(2.)).bg(border))
                    .child(app::chrome::window_caption_controls(
                        "screenshots-win",
                        window,
                        true,
                    ))
                    .child(
                        Button::new("close")
                            .icon(IconName::X)
                            .ghost()
                            .small()
                            .tooltip(crate::i18n::tr("关闭", "Close"))
                            .accessibility_label(crate::i18n::tr(
                                "关闭截图",
                                "Close screenshots",
                            ))
                            .on_click(|_, window, cx| app::dismiss(window, cx, true)),
                    ),
            )
    }

    fn compact_footer(&self, status: impl Into<SharedString>, cx: &App) -> Div {
        let theme = cx.theme();
        div()
            .h(px(32.))
            .flex_shrink_0()
            .bg(theme.group_box)
            .px(px(12.))
            .border_t_1()
            .border_color(theme.border)
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .text_xs()
            .text_color(theme.muted_foreground)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(Kbd::label("Enter"))
                            .child(crate::i18n::tr("复制", "Copy")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(Kbd::label("Ctrl+S"))
                            .child(crate::i18n::tr("另存", "Save")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(Kbd::label("Esc"))
                            .child(crate::i18n::tr("关闭", "Close")),
                    ),
            )
            .child(
                div()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(px(11.))
                    .child(status.into()),
            )
    }

    fn inline_ocr_panel(
        &self,
        cx: &mut Context<Self>,
        busy: bool,
    ) -> impl IntoElement {
        let archived = self.archived.as_ref().map(|(id, _)| *id);
        let (border, group_box, foreground, muted, secondary, success) = {
            let t = cx.theme();
            (
                t.border,
                t.group_box,
                t.foreground,
                t.muted_foreground,
                t.secondary,
                t.success,
            )
        };
        let backend = self
            .recognition
            .as_ref()
            .map(|r| r.backend.clone());
        let text_empty = self.recognized_text.read(cx).value().is_empty();
        let has_selection = self.ocr_preview.selection().is_some();

        div()
            .h(px(136.))
            .flex_shrink_0()
            .border_t_1()
            .border_color(border)
            .bg(group_box)
            .flex()
            .flex_col()
            .child(
                div()
                    .h(px(30.))
                    .flex_shrink_0()
                    .px(px(10.))
                    .border_b_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .min_w_0()
                            .child(
                                Icon::new(IconName::FileText)
                                    .size(px(13.))
                                    .text_color(success),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(foreground)
                                    .child(if self.recognizing.is_some() {
                                        crate::i18n::tr("正在识别文字…", "Recognizing text...")
                                    } else {
                                        crate::i18n::tr("OCR 识别结果", "OCR Result")
                                    }),
                            )
                            .when_some(backend, |row, backend| {
                                row.child(
                                    div()
                                        .px(px(5.))
                                        .py(px(1.))
                                        .rounded(px(4.))
                                        .bg(secondary)
                                        .text_size(px(10.5))
                                        .text_color(success)
                                        .truncate()
                                        .child(backend),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .when(self.recognition.is_some() && archived.is_none(), |buttons| {
                                buttons.child(
                                    Button::new("archive-ocr")
                                        .xsmall()
                                        .ghost()
                                        .label(crate::i18n::tr("归档", "Archive"))
                                        .tooltip(crate::i18n::tr(
                                            "归档 OCR 结果",
                                            "Archive OCR result",
                                        ))
                                        .disabled(busy)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if let Some(result) = &this.recognition {
                                                this.history_action(
                                                    HistoryAction::Archive(result.clone()),
                                                    window,
                                                    cx,
                                                );
                                            }
                                        })),
                                )
                            })
                            .when_some(archived, |buttons, id| {
                                buttons
                                    .child(
                                        Button::new("revise-ocr")
                                            .xsmall()
                                            .ghost()
                                            .label(if self.correcting {
                                                crate::i18n::tr("保存", "Save")
                                            } else {
                                                crate::i18n::tr("修订", "Revise")
                                            })
                                            .disabled(busy)
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                if this.correcting {
                                                    if let Some(result) = &this.recognition {
                                                        let text = this
                                                            .recognized_text
                                                            .read(cx)
                                                            .value()
                                                            .to_string();
                                                        this.history_action(
                                                            HistoryAction::Revise(
                                                                id,
                                                                text,
                                                                result.text(),
                                                            ),
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                } else {
                                                    this.correcting = true;
                                                    this.recognized_text.update(cx, |ed, cx| {
                                                        ed.focus(window, cx);
                                                    });
                                                    cx.notify();
                                                }
                                            })),
                                    )
                                    .when_some(self.archived.as_ref(), |buttons, (_, versions)| {
                                        let versions = versions.clone();
                                        let panel = cx.weak_entity();
                                        let original = self
                                            .recognition
                                            .as_ref()
                                            .map(|r| r.text())
                                            .unwrap_or_default();
                                        buttons.child(
                                            Button::new("ocr-versions")
                                                .icon(IconName::List)
                                                .xsmall()
                                                .ghost()
                                                .tooltip(crate::i18n::tr(
                                                    "恢复历史版本",
                                                    "Restore a version",
                                                ))
                                                .disabled(
                                                    busy || self.correcting || versions.is_empty(),
                                                )
                                                .dropdown_menu(move |menu, _, _| {
                                                    let choices = versions
                                                        .iter()
                                                        .enumerate()
                                                        .skip(1)
                                                        .map(|(i, text)| {
                                                            (
                                                                crate::i18n::tr_format!(
                                                                    "修订版本 {}",
                                                                    "Revision {}",
                                                                    versions.len() - i
                                                                ),
                                                                text.clone(),
                                                            )
                                                        })
                                                        .chain(std::iter::once((
                                                            crate::i18n::tr(
                                                                "原始识别结果",
                                                                "Original recognition",
                                                            )
                                                            .to_string(),
                                                            original.clone(),
                                                        )));
                                                    choices.fold(menu, |menu, (label, text)| {
                                                        let panel = panel.clone();
                                                        let original = original.clone();
                                                        menu.item(
                                                            PopupMenuItem::new(label).on_click(
                                                                move |_, window, cx| {
                                                                    let _ = panel.update(
                                                                        cx,
                                                                        |panel, cx| {
                                                                            panel.history_action(
                                                                                HistoryAction::Revise(
                                                                                    id,
                                                                                    text.clone(),
                                                                                    original
                                                                                        .clone(),
                                                                                ),
                                                                                window,
                                                                                cx,
                                                                            );
                                                                        },
                                                                    );
                                                                },
                                                            ),
                                                        )
                                                    })
                                                }),
                                        )
                                    })
                            })
                            .when(has_selection, |buttons| {
                                buttons.child(
                                    Button::new("copy-ocr-selection")
                                        .xsmall()
                                        .ghost()
                                        .label(crate::i18n::tr("复制选区", "Copy selection"))
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            if let (Some(result), Some(range)) = (
                                                &this.recognition,
                                                this.ocr_preview.selection(),
                                            ) {
                                                this.error = platform::clipboard::write_text(
                                                    window,
                                                    result.selected_text(range),
                                                )
                                                .err()
                                                .map(|error| error.to_string());
                                                cx.notify();
                                            }
                                        })),
                                )
                            })
                            .child(
                                Button::new("copy-ocr-text")
                                    .xsmall()
                                    .primary()
                                    .label(crate::i18n::tr("复制全部", "Copy all"))
                                    .disabled(text_empty)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let text =
                                            this.recognized_text.read(cx).value().to_string();
                                        this.error = platform::clipboard::write_text(window, text)
                                            .err()
                                            .map(|error| error.to_string());
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("close-ocr-drawer")
                                    .icon(IconName::X)
                                    .xsmall()
                                    .ghost()
                                    .tooltip(crate::i18n::tr("收起 OCR", "Close OCR"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.clear_ocr_state();
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p(px(6.))
                    .when(self.recognizing.is_some(), |body| {
                        body.flex()
                            .items_center()
                            .justify_center()
                            .gap_2()
                            .child(Spinner::new().small())
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(crate::i18n::tr(
                                        "正在识别截图中的文字…",
                                        "Recognizing text in screenshot...",
                                    )),
                            )
                    })
                    .when(self.recognizing.is_none(), |body| {
                        body.child(crate::field_style::hover(
                            &self.recognized_text,
                            Textarea::new(&self.recognized_text)
                                .size_full()
                                .readonly(!self.correcting || busy),
                        ))
                    }),
            )
    }

    fn recognition_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        busy: bool,
    ) -> impl IntoElement {
        let archived = self.archived.as_ref().map(|(id, _)| *id);
        let (background, border, group_box) = {
            let t = cx.theme();
            (t.background, t.border, t.group_box)
        };
        crate::ui::form_with_tab_navigation()
            .size_full()
            .bg(background)
            .flex()
            .flex_col()
            .child(self.compact_header(true, window, cx, busy))
            .child(
                div()
                    .h(px(34.))
                    .flex_shrink_0()
                    .px(px(10.))
                    .border_b_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("back-to-screenshots")
                                    .icon(IconName::ArrowLeft)
                                    .xsmall()
                                    .ghost()
                                    .label(crate::i18n::tr("返回归档", "Back"))
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.clear_ocr_state();
                                        this.history_action(HistoryAction::List, window, cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("ocr-zoom-out")
                                    .icon(IconName::Minus)
                                    .xsmall()
                                    .ghost()
                                    .tooltip(crate::i18n::tr("缩小", "Zoom out"))
                                    .disabled(self.recognition.is_none())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ocr_preview.zoom_out();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("ocr-fit")
                                    .xsmall()
                                    .ghost()
                                    .label(crate::i18n::tr("适应", "Fit"))
                                    .disabled(self.recognition.is_none())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ocr_preview.fit();
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("ocr-zoom-in")
                                    .icon(IconName::Plus)
                                    .xsmall()
                                    .ghost()
                                    .tooltip(crate::i18n::tr("放大", "Zoom in"))
                                    .disabled(self.recognition.is_none())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.ocr_preview.zoom_in();
                                        cx.notify();
                                    })),
                            )
                            .when_some(archived.filter(|_| !self.correcting), |row, id| {
                                row.child(
                                    Button::new("delete-ocr")
                                        .icon(IconName::Trash)
                                        .xsmall()
                                        .ghost()
                                        .tooltip(crate::i18n::tr(
                                            "删除 OCR 结果",
                                            "Delete OCR result",
                                        ))
                                        .disabled(busy)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.history_action(
                                                HistoryAction::Delete(id),
                                                window,
                                                cx,
                                            );
                                        })),
                                )
                            }),
                    ),
            )
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .p(px(8.))
                    .flex()
                    .when_some(self.recognition.as_ref(), |pane, result| {
                        pane.child(
                            div()
                                .id("ocr-image-preview")
                                .flex_1()
                                .min_w_0()
                                .rounded(px(6.))
                                .border_1()
                                .border_color(border)
                                .bg(group_box)
                                .overflow_hidden()
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, event: &MouseDownEvent, _, cx| {
                                        if let Some(result) = &this.recognition {
                                            this.ocr_preview.select(
                                                result,
                                                event.position,
                                                event.modifiers.shift,
                                            );
                                            cx.notify();
                                        }
                                    }),
                                )
                                .on_mouse_down(
                                    MouseButton::Middle,
                                    cx.listener(|this, event: &MouseDownEvent, _, _| {
                                        this.ocr_preview.press_pan(event.position);
                                    }),
                                )
                                .on_mouse_move(cx.listener(
                                    |this, event: &MouseMoveEvent, _, cx| {
                                        if let Some(result) = &this.recognition
                                            && this.ocr_preview.drag(result, event)
                                        {
                                            cx.notify();
                                        }
                                    },
                                ))
                                .child(self.ocr_preview.surface(result, window, cx)),
                        )
                    }),
            )
            .child(self.inline_ocr_panel(cx, busy))
            .when_some(self.error.clone(), |pane, error| {
                pane.child(
                    div()
                        .px_3()
                        .pb_2()
                        .child(Alert::error("ocr-error-alert", error)),
                )
            })
            .child(self.compact_footer(
                crate::i18n::tr("OCR 归档预览", "OCR archive preview"),
                cx,
            ))
    }

    fn ocr_history_view(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
        busy: bool,
    ) -> impl IntoElement {
        let entries = self.ocr_history.as_deref().unwrap_or(&[]);
        let (background, border, foreground, muted) = {
            let t = cx.theme();
            (t.background, t.border, t.foreground, t.muted_foreground)
        };
        div()
            .size_full()
            .bg(background)
            .flex()
            .flex_col()
            .child(self.compact_header(true, window, cx, busy))
            .child(
                div()
                    .h(px(34.))
                    .flex_shrink_0()
                    .px(px(12.))
                    .border_b_1()
                    .border_color(border)
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child(crate::i18n::tr_format!(
                                "已归档 {} 条识别记录",
                                "{} archived OCR records",
                                entries.len()
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                Button::new("backup-ocr")
                                    .icon(IconName::Download)
                                    .xsmall()
                                    .ghost()
                                    .label(crate::i18n::tr("备份", "Backup"))
                                    .tooltip(crate::i18n::tr(
                                        "备份 OCR 历史",
                                        "Back up OCR history",
                                    ))
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.transfer_ocr_backup(false, cx)
                                    })),
                            )
                            .child(
                                Button::new("restore-ocr")
                                    .icon(IconName::Upload)
                                    .xsmall()
                                    .ghost()
                                    .label(crate::i18n::tr("恢复", "Restore"))
                                    .tooltip(crate::i18n::tr(
                                        "从备份替换 OCR 历史",
                                        "Replace OCR history from backup",
                                    ))
                                    .disabled(busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.transfer_ocr_backup(true, cx)
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .id("ocr-archive-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .p(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .children(entries.iter().map(|entry| {
                        let id = entry.id;
                        Button::new(("archived-ocr-result", id as usize))
                            .w_full()
                            .h(px(34.))
                            .px(px(10.))
                            .ghost()
                            .disabled(busy)
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.5))
                                            .text_color(foreground)
                                            .child(entry.label.clone()),
                                    )
                                    .child(
                                        Icon::new(IconName::ChevronRight)
                                            .size(px(14.))
                                            .text_color(muted),
                                    ),
                            )
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.history_action(HistoryAction::Open(id), window, cx);
                            }))
                    }))
                    .when(entries.is_empty(), |pane| {
                        pane.flex_1()
                            .items_center()
                            .justify_center()
                            .child(
                                Empty::new().header(EmptyHeader::new().description(
                                    EmptyDescription::new().child(crate::i18n::tr(
                                        "没有归档结果",
                                        "No archived results",
                                    )),
                                )),
                            )
                    }),
            )
            .when_some(self.error.clone(), |pane, error| {
                pane.child(
                    div()
                        .px_3()
                        .pb_2()
                        .child(Alert::error("ocr-archive-error-alert", error)),
                )
            })
            .child(self.compact_footer(
                crate::i18n::tr_format!("共 {} 条归档", "{} archived", entries.len()),
                cx,
            ))
    }

    fn history_view(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        busy: bool,
    ) -> impl IntoElement {
        let visible_indices = self.filtered_indices();
        let selected_index = if visible_indices.contains(&self.selected) {
            Some(self.selected)
        } else {
            visible_indices.first().copied()
        };
        let selected = selected_index.and_then(|i| self.history.get(i));
        let copy = selected.map(|image| image.path.clone());
        let save = copy.clone();
        let recognize = copy.clone();
        let remove = selected.map(|image| image.id.clone());
        let edit = selected
            .filter(|image| image.editable)
            .map(|image| image.id.clone());
        let meta_label = selected.map(|image| format!("{} × {} · PNG", image.width, image.height));
        let status_badge = selected.and_then(|image| {
            if image.editable {
                Some((crate::i18n::tr("可编辑", "Editable"), true))
            } else if image.pinned {
                Some((crate::i18n::tr("已贴图", "Pinned"), false))
            } else {
                None
            }
        });
        let ocr_open = self.recognizing.is_some() || self.recognition.is_some();
        let filter = self.filter;
        let (
            background,
            sidebar,
            border,
            primary,
            foreground,
            muted,
            secondary,
            success,
            group_box,
            list_active,
            list_hover,
            mono_font,
        ) = {
            let t = cx.theme();
            (
                t.background,
                t.sidebar,
                t.border,
                t.primary,
                t.foreground,
                t.muted_foreground,
                t.secondary,
                t.success,
                t.group_box,
                t.list_active,
                t.list_hover,
                t.mono_font_family.clone(),
            )
        };

        crate::ui::form_with_tab_navigation()
            .size_full()
            .bg(background)
            .flex()
            .flex_col()
            .child(self.compact_header(false, window, cx, busy))
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .w(px(158.))
                            .flex_shrink_0()
                            .bg(sidebar)
                            .border_r_1()
                            .border_color(border)
                            .flex()
                            .flex_col()
                            .min_h_0()
                            .child(
                                div()
                                    .h(px(32.))
                                    .flex_shrink_0()
                                    .px(px(6.))
                                    .border_b_1()
                                    .border_color(border)
                                    .flex()
                                    .items_center()
                                    .gap(px(3.))
                                    .children(
                                        [
                                            (ScreenshotFilter::All, crate::i18n::tr("全部", "All")),
                                            (
                                                ScreenshotFilter::Editable,
                                                crate::i18n::tr("可编辑", "Edit"),
                                            ),
                                            (
                                                ScreenshotFilter::Pinned,
                                                crate::i18n::tr("已贴图", "Pin"),
                                            ),
                                        ]
                                        .into_iter()
                                        .enumerate()
                                        .map(|(i, (target, label))| {
                                            let active = filter == target;
                                            Button::new(("shot-filter", i))
                                                .xsmall()
                                                .flex_1()
                                                .label(label)
                                                .when(active, |b| b.primary())
                                                .when(!active, |b| b.ghost())
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.set_filter(target, cx);
                                                }))
                                        }),
                                    ),
                            )
                            .child(
                                div()
                                    .id("screenshot-history")
                                    .flex_1()
                                    .min_h_0()
                                    .p(px(6.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .overflow_y_scroll()
                                    .children(visible_indices.iter().map(|&index| {
                                        let image = &self.history[index];
                                        let label = format!("{}×{}", image.width, image.height);
                                        let is_selected = selected_index == Some(index);
                                        let badge = if image.editable {
                                            Some((crate::i18n::tr("可编辑", "Edit"), true))
                                        } else if image.pinned {
                                            Some((crate::i18n::tr("贴图", "Pin"), false))
                                        } else {
                                            None
                                        };
                                        div()
                                            .id(("screenshot", index))
                                            .role(Role::Button)
                                            .aria_label(label.clone())
                                            .flex_shrink_0()
                                            .cursor_pointer()
                                            .rounded(px(6.))
                                            .p(px(5.))
                                            .border_1()
                                            .border_color(if is_selected {
                                                primary
                                            } else {
                                                border
                                            })
                                            .bg(if is_selected {
                                                list_active
                                            } else {
                                                group_box
                                            })
                                            .hover(move |s| s.bg(list_hover))
                                            .flex()
                                            .flex_col()
                                            .gap(px(4.))
                                            .child(
                                                div()
                                                    .w_full()
                                                    .h(px(54.))
                                                    .rounded(px(4.))
                                                    .border_1()
                                                    .border_color(border)
                                                    .bg(secondary)
                                                    .overflow_hidden()
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        img(image.path.clone())
                                                            .size_full()
                                                            .object_fit(ObjectFit::Contain),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap_1()
                                                    .child(
                                                        div()
                                                            .font_family(mono_font.clone())
                                                            .text_size(px(10.5))
                                                            .text_color(if is_selected {
                                                                foreground
                                                            } else {
                                                                muted
                                                            })
                                                            .truncate()
                                                            .child(label),
                                                    )
                                                    .when_some(badge, |row, (text, editable)| {
                                                        row.child(
                                                            div()
                                                                .px(px(4.))
                                                                .py(px(1.))
                                                                .rounded(px(3.))
                                                                .bg(secondary)
                                                                .text_size(px(9.5))
                                                                .text_color(if editable {
                                                                    success
                                                                } else {
                                                                    muted
                                                                })
                                                                .child(text),
                                                        )
                                                    }),
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.select_index(index, cx);
                                            }))
                                    })),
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
                                    .h(px(36.))
                                    .flex_shrink_0()
                                    .px(px(10.))
                                    .border_b_1()
                                    .border_color(border)
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(6.))
                                            .min_w_0()
                                            .when_some(meta_label, |row, meta| {
                                                row.child(
                                                    div()
                                                        .font_family(mono_font.clone())
                                                        .text_size(px(11.5))
                                                        .text_color(foreground)
                                                        .truncate()
                                                        .child(meta),
                                                )
                                            })
                                            .when_some(status_badge, |row, (text, editable)| {
                                                row.child(
                                                    div()
                                                        .px(px(5.))
                                                        .py(px(1.))
                                                        .rounded(px(4.))
                                                        .bg(secondary)
                                                        .text_size(px(10.5))
                                                        .text_color(if editable {
                                                            success
                                                        } else {
                                                            muted
                                                        })
                                                        .child(text),
                                                )
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .flex_shrink_0()
                                            .child(
                                                Button::new("copy-screenshot")
                                                    .primary()
                                                    .xsmall()
                                                    .label(crate::i18n::tr("复制", "Copy"))
                                                    .tooltip(crate::i18n::tr(
                                                        "复制截图",
                                                        "Copy screenshot",
                                                    ))
                                                    .disabled(copy.is_none() || busy)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            if let Some(path) = &copy {
                                                                this.copy(
                                                                    path.clone(),
                                                                    window,
                                                                    cx,
                                                                );
                                                            }
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new("edit-screenshot")
                                                    .ghost()
                                                    .xsmall()
                                                    .label(crate::i18n::tr("标注", "Edit"))
                                                    .tooltip(crate::i18n::tr(
                                                        "编辑截图标注",
                                                        "Edit screenshot annotation",
                                                    ))
                                                    .disabled(edit.is_none() || busy)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            if let Some(id) = &edit {
                                                                this.capture(
                                                                    Some(id.clone()),
                                                                    window,
                                                                    cx,
                                                                );
                                                            }
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new("ocr-screenshot")
                                                    .xsmall()
                                                    .when(ocr_open, |b| b.outline())
                                                    .when(!ocr_open, |b| b.ghost())
                                                    .toggled(ocr_open)
                                                    .label("OCR")
                                                    .tooltip(crate::i18n::tr(
                                                        "识别截图文字",
                                                        "Recognize text in screenshot",
                                                    ))
                                                    .disabled((!ocr_open && recognize.is_none()) || busy)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            if this.recognizing.is_some()
                                                                || this.recognition.is_some()
                                                            {
                                                                this.clear_ocr_state();
                                                                cx.notify();
                                                            } else if let Some(path) = &recognize {
                                                                this.recognize(
                                                                    path.clone(),
                                                                    window,
                                                                    cx,
                                                                );
                                                            }
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new("save-screenshot")
                                                    .ghost()
                                                    .xsmall()
                                                    .label(crate::i18n::tr("另存", "Save"))
                                                    .tooltip(crate::i18n::tr(
                                                        "保存截图",
                                                        "Save screenshot",
                                                    ))
                                                    .disabled(save.is_none() || busy)
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            if let Some(path) = &save {
                                                                this.save(path.clone(), cx);
                                                            }
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Button::new("delete-screenshot")
                                                    .icon(IconName::Trash)
                                                    .ghost()
                                                    .xsmall()
                                                    .tooltip(crate::i18n::tr(
                                                        "删除截图",
                                                        "Delete screenshot",
                                                    ))
                                                    .accessibility_label(crate::i18n::tr(
                                                        "删除截图",
                                                        "Delete screenshot",
                                                    ))
                                                    .disabled(remove.is_none() || busy)
                                                    .on_click(cx.listener(
                                                        move |this, _, _, cx| {
                                                            if let Some(id) = &remove {
                                                                this.remove(id.clone(), cx);
                                                            }
                                                        },
                                                    )),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .min_h_0()
                                    .p(px(8.))
                                    .flex()
                                    .flex_col()
                                    .gap(px(6.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .min_h_0()
                                            .rounded(px(6.))
                                            .bg(group_box)
                                            .border_1()
                                            .border_color(border)
                                            .p(px(6.))
                                            .overflow_hidden()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when_some(
                                                self.recognition.as_ref(),
                                                |pane, result| {
                                                    pane.child(
                                                        div()
                                                            .id("ocr-image-preview")
                                                            .size_full()
                                                            .overflow_hidden()
                                                            .on_mouse_down(
                                                                MouseButton::Left,
                                                                cx.listener(
                                                                    |this,
                                                                     event: &MouseDownEvent,
                                                                     _,
                                                                     cx| {
                                                                        if let Some(result) =
                                                                            &this.recognition
                                                                        {
                                                                            this.ocr_preview.select(
                                                                                result,
                                                                                event.position,
                                                                                event
                                                                                    .modifiers
                                                                                    .shift,
                                                                            );
                                                                            cx.notify();
                                                                        }
                                                                    },
                                                                ),
                                                            )
                                                            .on_mouse_down(
                                                                MouseButton::Middle,
                                                                cx.listener(
                                                                    |this,
                                                                     event: &MouseDownEvent,
                                                                     _,
                                                                     _| {
                                                                        this.ocr_preview.press_pan(
                                                                            event.position,
                                                                        );
                                                                    },
                                                                ),
                                                            )
                                                            .on_mouse_move(cx.listener(
                                                                |this,
                                                                 event: &MouseMoveEvent,
                                                                 _,
                                                                 cx| {
                                                                    if let Some(result) =
                                                                        &this.recognition
                                                                        && this
                                                                            .ocr_preview
                                                                            .drag(result, event)
                                                                    {
                                                                        cx.notify();
                                                                    }
                                                                },
                                                            ))
                                                            .child(
                                                                self.ocr_preview
                                                                    .surface(result, window, cx),
                                                            ),
                                                    )
                                                },
                                            )
                                            .when(self.recognition.is_none(), |pane| {
                                                pane.when_some(
                                                    selected_index
                                                        .and_then(|i| self.history.get(i)),
                                                    |pane, image| {
                                                        pane.child(
                                                            img(image.path.clone())
                                                                .size_full()
                                                                .object_fit(ObjectFit::Contain),
                                                        )
                                                    },
                                                )
                                                .when(visible_indices.is_empty(), |pane| {
                                                    pane.child(if self.load.is_some() {
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap_2()
                                                            .child(Spinner::new().small())
                                                            .child(crate::i18n::tr(
                                                                "加载中",
                                                                "Loading",
                                                            ))
                                                            .into_any_element()
                                                    } else {
                                                        Empty::new()
                                                            .header(
                                                                EmptyHeader::new().description(
                                                                    EmptyDescription::new().child(
                                                                        crate::i18n::tr(
                                                                            "没有截图",
                                                                            "No screenshots",
                                                                        ),
                                                                    ),
                                                                ),
                                                            )
                                                            .into_any_element()
                                                    })
                                                })
                                            }),
                                    )
                                    .when(self.recognition.is_some(), |stage| {
                                        stage.child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .justify_end()
                                                .gap_1()
                                                .flex_shrink_0()
                                                .child(
                                                    Button::new("ocr-zoom-out")
                                                        .icon(IconName::Minus)
                                                        .xsmall()
                                                        .ghost()
                                                        .tooltip(crate::i18n::tr(
                                                            "缩小",
                                                            "Zoom out",
                                                        ))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.ocr_preview.zoom_out();
                                                            cx.notify();
                                                        })),
                                                )
                                                .child(
                                                    Button::new("ocr-fit")
                                                        .xsmall()
                                                        .ghost()
                                                        .label(crate::i18n::tr("适应", "Fit"))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.ocr_preview.fit();
                                                            cx.notify();
                                                        })),
                                                )
                                                .child(
                                                    Button::new("ocr-zoom-in")
                                                        .icon(IconName::Plus)
                                                        .xsmall()
                                                        .ghost()
                                                        .tooltip(crate::i18n::tr(
                                                            "放大",
                                                            "Zoom in",
                                                        ))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.ocr_preview.zoom_in();
                                                            cx.notify();
                                                        })),
                                                ),
                                        )
                                    }),
                            )
                            .when(ocr_open, |pane| pane.child(self.inline_ocr_panel(cx, busy))),
                    ),
            )
            .when_some(self.error.clone(), |pane, error| {
                pane.child(
                    div()
                        .px_3()
                        .pb_2()
                        .child(Alert::error("screenshot-error-alert", error)),
                )
            })
            .child(self.compact_footer(
                crate::i18n::tr_format!(
                    "共 {} 张截图",
                    "{} screenshots",
                    visible_indices.len()
                ),
                cx,
            ))
    }
}
