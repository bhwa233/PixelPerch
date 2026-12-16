use super::{Mode, WindowHost};
use crate::{
    desktop_cards::{CardEntry, CardKind, DesktopCardsState, NoteVisibility},
    platform,
    screenshots::PinBounds,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::Disableable;
use gpui_kit::component::{
    button::{Button, ButtonVariants},
    checkbox::Checkbox,
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::collections::HashMap;

struct OverviewHost(AnyWindowHandle, WeakEntity<OverviewView>);
impl Global for OverviewHost {}

struct CardsRuntime {
    state: DesktopCardsState,
    hidden: bool,
    fullscreen_displays: HashMap<DisplayId, usize>,
    windows: HashMap<String, AnyWindowHandle>,
    pending_save: Option<Task<()>>,
}
impl Global for CardsRuntime {}

pub(super) fn cards_topmost(bounds: PinBounds, cx: &App) -> bool {
    !cx.global::<CardsRuntime>().state.yield_fullscreen || !covered(bounds, cx)
}

pub(super) fn note_visibility(bounds: PinBounds, cx: &App) -> NoteVisibility {
    NoteVisibility::resolve(cards_hidden(cx), covered(bounds, cx))
}

pub(super) fn capsule_visible(bounds: PinBounds, hidden: bool, cx: &App) -> bool {
    NoteVisibility::resolve(hidden, covered(bounds, cx)) == NoteVisibility::Visible
}

fn covered(bounds: PinBounds, cx: &App) -> bool {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromRect};
    let fullscreen = &cx.global::<CardsRuntime>().fullscreen_displays;
    if fullscreen.is_empty() {
        return false;
    };
    let rect = RECT {
        left: bounds.x,
        top: bounds.y,
        right: bounds.x.saturating_add(bounds.width),
        bottom: bounds.y.saturating_add(bounds.height),
    };
    let monitor = unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) };
    fullscreen.contains_key(&DisplayId::new(monitor as u64))
}

pub(super) fn card_topmost(key: &str, cx: &App) -> bool {
    cx.try_global::<CardsRuntime>()
        .and_then(|rt| rt.state.cards.get(key))
        .is_none_or(|entry| entry.topmost)
}

pub(super) fn effective_topmost(key: &str, bounds: PinBounds, cx: &App) -> bool {
    card_topmost(key, cx) && cards_topmost(bounds, cx)
}

fn card_uses_taskbar(key: &str) -> bool {
    key.starts_with("note:") || key.starts_with("screenshot:")
}

pub(super) fn set_card_topmost(key: &str, topmost: bool, cx: &mut App) {
    if !cx.has_global::<CardsRuntime>() {
        return;
    }
    let handle = {
        let rt = cx.global_mut::<CardsRuntime>();
        let mut changed = false;
        if let Some(entry) = rt.state.cards.get_mut(key)
            && entry.topmost != topmost
        {
            entry.topmost = topmost;
            changed = true;
        }
        let handle = rt.windows.get(key).copied();
        if changed {
            save_layout(cx);
        }
        handle
    };
    if let Some(note_id) = key
        .strip_prefix("note:")
        .and_then(|value| value.parse::<i64>().ok())
    {
        super::note_capsules::sync_topmost(note_id, topmost, cx);
    }
    if let Some(handle) = handle {
        let sync_taskbar = card_uses_taskbar(key);
        let _ = handle.update(cx, |_, window, cx| {
            if sync_taskbar {
                let _ = platform::set_taskbar_visible(window, !topmost);
            }
            if let Ok(bounds) = platform::pin_bounds(window) {
                let _ = platform::host::set_topmost(window, topmost && cards_topmost(bounds, cx));
            }
        });
    }
}

pub(super) fn cards_hidden(cx: &App) -> bool {
    cx.global::<CardsRuntime>().hidden
}

pub(super) fn show_card(window: &mut Window, cx: &mut App) {
    if platform::pin_bounds(window)
        .is_ok_and(|bounds| note_visibility(bounds, cx) == NoteVisibility::Visible)
    {
        recover_card_bounds(window, cx);
        WindowHost::show(window, cx);
    }
}

pub(super) fn is_minimized(window: &Window) -> bool {
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsIconic(platform::hwnd(window)) != 0 }
}

fn recover_card_bounds(window: &mut Window, cx: &mut App) {
    if is_minimized(window) {
        return;
    }
    let result = (|| {
        let bounds = platform::pin_bounds(window)?;
        let recovered = platform::recover_pin_bounds(bounds)?;
        if recovered != bounds {
            platform::set_pin_bounds(window, recovered, cards_topmost(recovered, cx))?;
            window.bounds_changed(cx);
        }
        Ok::<_, std::io::Error>(())
    })();
    if let Err(error) = result {
        platform::startup_error(error.to_string(), cx).detach();
    }
}
pub(super) fn toggle_cards(cx: &mut App) {
    let runtime = cx.global_mut::<CardsRuntime>();
    if runtime.windows.is_empty() && !runtime.hidden {
        return;
    }
    runtime.hidden = !runtime.hidden;
    let hidden = runtime.hidden;
    let handles: Vec<_> = runtime
        .windows
        .iter()
        .filter(|(key, _)| !key.starts_with("note:"))
        .map(|(_, handle)| *handle)
        .collect();
    super::note_cards::sync_visibility(true, cx);
    for handle in handles {
        let _ = handle.update(cx, |_, window, cx| {
            if hidden {
                WindowHost::hide(window, cx, false);
            } else {
                recover_card_bounds(window, cx);
                WindowHost::show(window, cx);
            }
        });
    }
    refresh_overview(cx);
    super::note_capsules::notify_changed(cx);
}

fn refresh_overview(cx: &mut App) {
    if let Some(OverviewHost(_, view)) = cx.try_global::<OverviewHost>() {
        let view = view.clone();
        cx.defer(move |cx| {
            let _ = view.update(cx, |view, cx| view.refresh(cx));
        });
    }
}

fn save_layout(cx: &mut App) {
    let runtime = cx.global_mut::<CardsRuntime>();
    let previous = runtime.pending_save.take();
    let state = runtime.state.clone();
    // Keep layout saves in event order so a move cannot overwrite a later unpin.
    let pending = cx.background_spawn(async move {
        if let Some(previous) = previous {
            previous.await;
        }
        if let Err(error) = crate::storage::data_directory()
            .map_err(Into::into)
            .and_then(|directory| state.save(&directory))
        {
            platform::show_startup_message(crate::i18n::tr_format!(
                "无法保存桌面卡片布局：{error}",
                "Could not save desktop card layout: {error}"
            ));
        }
    });
    cx.global_mut::<CardsRuntime>().pending_save = Some(pending);
    refresh_overview(cx);
    super::note_capsules::notify_changed(cx);
}

fn update_fullscreen(windows: &mut HashMap<DisplayId, usize>) {
    use windows_sys::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONULL, MonitorFromWindow};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetWindowThreadProcessId, IsIconic, IsWindowVisible,
    };
    let foreground = platform::foreground();
    let monitor = unsafe { MonitorFromWindow(foreground, MONITOR_DEFAULTTONULL) };
    windows.retain(|display, handle| {
        let window = *handle as windows_sys::Win32::Foundation::HWND;
        *display != DisplayId::new(monitor as u64)
            && unsafe { IsWindowVisible(window) != 0 && IsIconic(window) == 0 }
            && platform::fullscreen_display(window) == Some(*display)
    });
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(foreground, &mut pid) };
    if pid != std::process::id()
        && let Some(display) = platform::fullscreen_display(foreground)
    {
        windows.insert(display, foreground as usize);
    }
}

pub(super) fn install(owner: AnyWindowHandle, cx: &mut App) -> Result<(), String> {
    let mut fullscreen = HashMap::new();
    update_fullscreen(&mut fullscreen);
    let directory = crate::storage::data_directory().map_err(|error| error.to_string())?;
    let state = DesktopCardsState::read(&directory).map_err(|error| {
        format!(
            "{}: {error}",
            directory.join("desktop-cards.json").display()
        )
    })?;
    cx.set_global(CardsRuntime {
        state,
        hidden: false,
        fullscreen_displays: fullscreen,
        windows: HashMap::new(),
        pending_save: None,
    });
    cx.on_app_quit(|cx| {
        let pending = cx.global_mut::<CardsRuntime>().pending_save.take();
        async move {
            if let Some(pending) = pending {
                pending.await;
            }
        }
    })
    .detach();
    cx.on_window_closed(|cx, id| {
        cx.global_mut::<CardsRuntime>()
            .windows
            .retain(|_, handle| handle.window_id() != id);
    })
    .detach();
    cx.observe_displays(|_, cx| {
        let handles: Vec<_> = cx
            .global::<CardsRuntime>()
            .windows
            .values()
            .copied()
            .collect();
        for handle in handles {
            let _ = handle.update(cx, |_, window, cx| {
                if platform::visible(window) {
                    recover_card_bounds(window, cx);
                }
            });
        }
    })
    .detach();
    let watch = cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(750))
                .await;
            cx.update(|cx| {
                let rt = cx.global_mut::<CardsRuntime>();
                let previous = rt.fullscreen_displays.clone();
                update_fullscreen(&mut rt.fullscreen_displays);
                if rt.fullscreen_displays == previous {
                    return;
                }
                let handles: Vec<_> = rt
                    .windows
                    .iter()
                    .map(|(key, handle)| (key.clone(), *handle))
                    .collect();
                super::note_capsules::apply_topmost(cx);
                super::note_cards::sync_visibility(false, cx);
                super::note_capsules::notify_changed(cx);
                for (key, handle) in handles {
                    let _ = handle.update(cx, |_, window, cx| {
                        if let Ok(bounds) = platform::pin_bounds(window) {
                            let _ = platform::host::set_topmost(
                                window,
                                effective_topmost(&key, bounds, cx),
                            );
                        }
                    });
                }
            });
        }
    });
    WindowHost::hold(owner, watch, cx);
    Ok(())
}

pub(crate) fn record_card(
    kind: CardKind,
    title: String,
    bounds: PinBounds,
    window: &Window,
    cx: &mut App,
) {
    if !cx.has_global::<CardsRuntime>() {
        return;
    }
    let key = kind.key();
    let rt = cx.global::<CardsRuntime>();
    let handle = window.window_handle();
    let saved_topmost = rt.state.cards.get(&key).map_or_else(
        || match &kind {
            CardKind::Note { id } => super::note_capsules::is_topmost(*id, cx),
            _ => true,
        },
        |entry| entry.topmost,
    );
    let topmost = saved_topmost && cards_topmost(bounds, cx);
    if rt.windows.get(&key).map(|old| old.window_id()) != Some(handle.window_id())
        || rt
            .state
            .cards
            .get(&key)
            .is_some_and(|entry| (entry.topmost && cards_topmost(entry.bounds, cx)) != topmost)
    {
        let _ = platform::host::set_topmost(window, topmost);
    }
    let rt = cx.global_mut::<CardsRuntime>();
    rt.windows.insert(key, handle);
    let entry = CardEntry {
        kind,
        title,
        bounds,
        topmost: saved_topmost,
        folded: false,
    };
    if rt.state.cards.get(&entry.kind.key()) != Some(&entry) {
        rt.state.upsert(entry);
        save_layout(cx);
    }
}

pub(crate) fn remove_card(key: &str, cx: &mut App) {
    if !cx.has_global::<CardsRuntime>() {
        return;
    }
    let rt = cx.global_mut::<CardsRuntime>();
    rt.windows.remove(key);
    if rt.state.remove(key) {
        save_layout(cx);
    }
}

fn unpin(kind: &CardKind, cx: &mut App) -> Result<(), String> {
    match kind {
        CardKind::Note { id } => super::note_cards::unpin(*id, cx),
        CardKind::Screenshot { id } => {
            super::screenshot_cards::unpin(id, cx).map_err(|error| error.to_string())
        }
        CardKind::Plugin { .. } => {
            let key = kind.key();
            let handle = cx.global::<CardsRuntime>().windows.get(&key).copied();
            if let Some(handle) = handle {
                handle
                    .update(cx, |_, window, _| window.remove_window())
                    .map_err(|error| error.to_string())?;
            } else {
                remove_card(&key, cx);
            }
            Ok(())
        }
    }
}

pub(crate) fn open_overview(cx: &mut App) {
    cx.defer(|cx| {
        if let Some(OverviewHost(handle, view)) = cx.try_global::<OverviewHost>() {
            let (handle, view) = (*handle, view.clone());
            if handle
                .update(cx, |_, window, cx| {
                    WindowHost::show(window, cx);
                    let _ = view.update(cx, |v, cx| v.refresh(cx));
                })
                .is_ok()
            {
                return;
            }
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(560.), px(420.)),
                cx,
            ))),
            window_min_size: Some(size(px(440.), px(320.))),
            kind: WindowKind::Normal,
            is_resizable: true,
            is_minimizable: true,
            titlebar: None,
            show: true,
            window_background: WindowBackgroundAppearance::MicaBackdrop,
            ..Default::default()
        };
        match WindowHost::open(options, Mode::Activate, cx, |window, cx| {
            window.set_window_title(crate::i18n::tr("桌面卡片总览", "Desktop Cards"));
            cx.new(OverviewView::new)
        }) {
            Ok((handle, view)) => cx.set_global(OverviewHost(handle, view.downgrade())),
            Err(error) => platform::startup_error(error, cx).detach(),
        }
    });
}

struct OverviewView {
    state: DesktopCardsState,
    message: Option<String>,
}

impl OverviewView {
    fn new(cx: &mut Context<Self>) -> Self {
        let state = cx
            .try_global::<CardsRuntime>()
            .map(|r| r.state.clone())
            .unwrap_or_default();
        Self {
            state,
            message: None,
        }
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if let Some(rt) = cx.try_global::<CardsRuntime>() {
            self.state = rt.state.clone();
        }
        cx.notify();
    }
}

impl Render for OverviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cards: Vec<CardEntry> = self
            .state
            .cards
            .values()
            .filter(|card| !matches!(card.kind, CardKind::Plugin { .. }))
            .cloned()
            .collect();
        let empty = cards.is_empty();
        let runtime = cx.global::<CardsRuntime>();
        let hidden = runtime.hidden;
        let can_toggle = hidden || !runtime.windows.is_empty();
        div()
            .size_full()
            .p_3()
            .flex()
            .flex_col()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .window_control_area(WindowControlArea::Drag)
                            .child(crate::i18n::tr("桌面卡片总览", "Desktop Cards Overview")),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(super::chrome::window_caption_controls(
                                "cards-overview-win",
                                window,
                                false,
                            ))
                            .child(
                                Button::new("cards-overview-close")
                                    .icon(IconName::X)
                                    .ghost()
                                    .tooltip(crate::i18n::tr(
                                        "关闭桌面卡片总览",
                                        "Close desktop cards overview",
                                    ))
                                    .accessibility_label(crate::i18n::tr(
                                        "关闭桌面卡片总览",
                                        "Close desktop cards overview",
                                    ))
                                    .on_click(|_, window, cx| WindowHost::hide(window, cx, true)),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Button::new("cards-toggle-visibility")
                            .label(if hidden {
                                crate::i18n::tr("显示卡片", "Show Cards")
                            } else {
                                crate::i18n::tr("隐藏卡片", "Hide Cards")
                            })
                            .disabled(!can_toggle)
                            .on_click(|_, _, cx| toggle_cards(cx)),
                    )
                    .child(
                        Button::new("cards-toggle-capsules")
                            .label(crate::i18n::tr("切换便签胶囊", "Toggle Note Capsules"))
                            .on_click(|_, _, cx| super::note_capsules::toggle_bar(cx)),
                    )
                    .child(
                        Button::new("cards-move-here")
                            .label(crate::i18n::tr(
                                "将卡片组移至鼠标所在屏幕",
                                "Move Group to Cursor Screen",
                            ))
                            .on_click(cx.listener(|view, _, _, cx| {
                                if let Some(mon) = platform::host::cursor_monitor() {
                                    view.refresh(cx);
                                    view.state.move_group_to_work_area(mon.work);
                                    let rt = cx.global::<CardsRuntime>();
                                    let placements: Vec<_> = rt
                                        .windows
                                        .iter()
                                        .filter_map(|(key, handle)| {
                                            Some((*handle, view.state.cards.get(key)?.bounds))
                                        })
                                        .collect();
                                    let result =
                                        placements.into_iter().try_for_each(|(handle, bounds)| {
                                            handle
                                                .update(cx, |_, window, cx| {
                                                    platform::set_pin_bounds(
                                                        window,
                                                        bounds,
                                                        cards_topmost(bounds, cx),
                                                    )?;
                                                    // SetWindowPos sends WM_MOVE while GPUI holds this window's update.
                                                    window.bounds_changed(cx);
                                                    Ok::<_, std::io::Error>(())
                                                })
                                                .map_err(|error| error.to_string())?
                                                .map_err(|error| error.to_string())
                                        });
                                    match result {
                                        Ok(()) => {
                                            view.refresh(cx);
                                            view.message = Some(
                                                crate::i18n::tr(
                                                    "已将卡片移至当前屏幕",
                                                    "Moved cards to current screen",
                                                )
                                                .to_owned(),
                                            );
                                        }
                                        Err(error) => {
                                            view.refresh(cx);
                                            view.message = Some(error);
                                        }
                                    }
                                    cx.notify();
                                } else {
                                    view.message =
                                        Some("Could not identify the cursor screen".to_owned());
                                    cx.notify();
                                }
                            })),
                    ),
            )
            .child(
                Checkbox::new("cards-yield-fs")
                    .label(crate::i18n::tr(
                        "全屏应用时退让",
                        "Yield behind fullscreen applications",
                    ))
                    .checked(self.state.yield_fullscreen)
                    .on_click(|checked: &bool, _, cx| {
                        cx.global_mut::<CardsRuntime>().state.yield_fullscreen = *checked;
                        save_layout(cx);
                    }),
            )
            .child(
                div()
                    .id("cards-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .children(cards.into_iter().map(|card| {
                        let key = card.kind.key();
                        let unpin_kind = card.kind.clone();
                        let kind = card.kind.clone();
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px_2()
                            .py_1()
                            .child(format!(
                                "[{}] {} ({}x{} at {},{})",
                                card.kind.kind_label(),
                                card.title,
                                card.bounds.width,
                                card.bounds.height,
                                card.bounds.x,
                                card.bounds.y
                            ))
                            .child(
                                div()
                                    .flex()
                                    .gap_1()
                                    .child(
                                        Button::new(SharedString::from(format!("card-open:{key}")))
                                            .ghost()
                                            .label(crate::i18n::tr("打开", "Open"))
                                            .accessibility_label(crate::i18n::tr_format!(
                                                "打开 {}",
                                                "Open {}",
                                                card.title
                                            ))
                                            .on_click(move |_, _, cx| match &kind {
                                                CardKind::Note { id } => super::open_note(*id, cx),
                                                CardKind::Screenshot { .. } => {
                                                    super::open_screenshot_history(cx)
                                                }
                                                CardKind::Plugin { .. } => unreachable!(),
                                            }),
                                    )
                                    .child(
                                        Button::new(SharedString::from(format!(
                                            "card-remove:{key}"
                                        )))
                                        .icon(IconName::Close)
                                        .ghost()
                                        .tooltip(crate::i18n::tr(
                                            "从桌面卡片总览移除",
                                            "Remove from desktop cards overview",
                                        ))
                                        .accessibility_label(crate::i18n::tr_format!(
                                            "从桌面卡片总览移除 {}",
                                            "Remove {} from desktop cards overview",
                                            card.title
                                        ))
                                        .on_click(
                                            cx.listener(move |view, _, _, cx| {
                                                view.message = unpin(&unpin_kind, cx).err();
                                                cx.notify();
                                            }),
                                        ),
                                    ),
                            )
                    }))
                    .when(empty, |list| {
                        list.child(div().p_2().text_sm().child(crate::i18n::tr(
                            "暂无固定的桌面卡片",
                            "No pinned desktop cards yet.",
                        )))
                    }),
            )
            .when_some(self.message.clone(), |pane, msg| {
                pane.child(div().text_sm().child(msg))
            })
    }
}
