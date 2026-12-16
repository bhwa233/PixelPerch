use super::{Mode, WindowHost};
use crate::{
    i18n::tr,
    platform::{self, tray::Command as Tray},
    settings::ModuleId,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::Selectable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::separator::Separator;
use gpui_kit::component::{ActiveTheme, Icon};
use gpui_kit::prelude::*;
use gpui_kit::*;

const MENU_WIDTH: f32 = 264.;
const ROW_HEIGHT: f32 = 34.;

struct TrayMenuHost(AnyWindowHandle, WeakEntity<TrayMenu>);
impl Global for TrayMenuHost {}

enum Entry {
    Item {
        icon: IconName,
        label: String,
        shortcut: Option<String>,
        command: Tray,
        accent: bool,
    },
    Separator,
}

pub(super) struct TrayMenu {
    entries: Vec<Entry>,
    selected: usize,
    focus: FocusHandle,
    _activation: Subscription,
}

impl TrayMenu {
    fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let activation = cx.observe_window_activation(window, |_, window, cx| {
            if !window.is_window_active() && platform::visible(window) {
                WindowHost::hide(window, cx, false);
            }
        });
        Self {
            entries: Vec::new(),
            selected: 0,
            focus: cx.focus_handle(),
            _activation: activation,
        }
    }

    fn refresh(&mut self, cx: &App) {
        let cfg = super::host_settings(cx);
        let mut entries = Vec::new();
        if cfg.module_enabled(ModuleId::Launcher) {
            entries.push(Entry::Item {
                icon: IconName::Search,
                label: tr("打开启动器", "Open Launcher").to_owned(),
                shortcut: Some(cfg.hotkeys.launcher.format()),
                command: Tray::Launcher,
                accent: false,
            });
        }
        if cfg.module_enabled(ModuleId::Clipboard) {
            entries.push(Entry::Item {
                icon: IconName::Clipboard,
                label: tr("打开剪贴板", "Open Clipboard").to_owned(),
                shortcut: Some(cfg.hotkeys.clipboard.format()),
                command: Tray::Clipboard,
                accent: false,
            });
        }
        if cfg.module_enabled(ModuleId::Notes) {
            entries.push(Entry::Item {
                icon: IconName::FileText,
                label: tr("便签", "Notes").to_owned(),
                shortcut: Some(cfg.hotkeys.notes.format()),
                command: Tray::Notes,
                accent: false,
            });
        }
        if cfg.module_enabled(ModuleId::Screenshots) {
            entries.push(Entry::Item {
                icon: IconName::Camera,
                label: tr("截图历史", "Screenshots").to_owned(),
                shortcut: Some(cfg.hotkeys.screenshot_history.format()),
                command: Tray::Screenshots,
                accent: false,
            });
        }
        entries.push(Entry::Separator);
        entries.push(Entry::Item {
            icon: IconName::Settings,
            label: tr("设置", "Settings").to_owned(),
            shortcut: None,
            command: Tray::Settings,
            accent: false,
        });
        entries.push(Entry::Separator);
        entries.push(Entry::Item {
            icon: IconName::X,
            label: tr("退出 spark233", "Quit spark233").to_owned(),
            shortcut: None,
            command: Tray::Quit,
            accent: false,
        });
        self.entries = entries;
        self.selected = self.first_item().unwrap_or(0);
    }

    fn first_item(&self) -> Option<usize> {
        self.entries
            .iter()
            .position(|entry| matches!(entry, Entry::Item { .. }))
    }

    fn move_selection(&mut self, delta: isize) {
        let indices: Vec<usize> = self
            .entries
            .iter()
            .enumerate()
            .filter_map(|(i, e)| matches!(e, Entry::Item { .. }).then_some(i))
            .collect();
        if indices.is_empty() {
            return;
        }
        let pos = indices
            .iter()
            .position(|&i| i == self.selected)
            .unwrap_or(0);
        let next = (pos as isize + delta).rem_euclid(indices.len() as isize) as usize;
        self.selected = indices[next];
    }

    fn estimated_height(&self) -> f32 {
        let mut h = 12. + 14. + 6.;
        for entry in &self.entries {
            h += match entry {
                Entry::Item { .. } => ROW_HEIGHT,
                Entry::Separator => 11.,
            };
        }
        h.ceil()
    }

    fn trigger(&mut self, index: usize, window: &Window, cx: &mut Context<Self>) {
        let Some(Entry::Item { command, .. }) = self.entries.get(index) else {
            return;
        };
        let command = command.clone();
        WindowHost::hide(window, cx, false);
        cx.defer(move |cx| super::dispatch_tray_command(command, cx));
    }
}

impl Render for TrayMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let accent = cx.theme().primary;
        let danger = cx.theme().danger;
        div()
            .id("tray-menu")
            .size_full()
            .bg(cx.theme().group_box)
            .border_1()
            .border_color(cx.theme().border)
            .rounded(px(6.))
            .p(px(6.))
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "escape" => WindowHost::hide(window, cx, false),
                    "up" => {
                        view.move_selection(-1);
                        cx.notify();
                    }
                    "down" => {
                        view.move_selection(1);
                        cx.notify();
                    }
                    "enter" => view.trigger(view.selected, window, cx),
                    _ => return,
                }
                window.prevent_default();
                cx.stop_propagation();
            }))
            .child(
                div()
                    .h(px(14.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        div()
                            .w(px(28.))
                            .h(px(3.))
                            .rounded_full()
                            .bg(muted.opacity(0.6)),
                    ),
            )
            .children(self.entries.iter().enumerate().map(|(index, entry)| {
                match entry {
                    Entry::Separator => div()
                        .mx(px(10.))
                        .my(px(5.))
                        .child(Separator::horizontal())
                        .into_any_element(),
                    Entry::Item {
                        icon,
                        label,
                        shortcut,
                        command,
                        accent: is_accent,
                    } => {
                        let selected = self.selected == index;
                        let is_quit = matches!(command, Tray::Quit);
                        let text_color = if is_quit {
                            danger
                        } else if *is_accent {
                            accent
                        } else {
                            cx.theme().foreground
                        };
                        let icon_color = if is_quit {
                            danger
                        } else if *is_accent {
                            accent
                        } else {
                            muted
                        };
                        Button::new(("tray-item", index))
                            .ghost()
                            .h(px(ROW_HEIGHT))
                            .px(px(10.))
                            .rounded(cx.theme().radius)
                            .selected(selected)
                            .accessibility_label(label.clone())
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(Icon::new(*icon).size(px(16.)).text_color(icon_color))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(14.))
                                            .text_color(text_color)
                                            .child(label.clone()),
                                    )
                                    .when_some(shortcut.clone(), |row, key| {
                                        row.child(Kbd::label(key))
                                    }),
                            )
                            .on_hover(cx.listener(move |view, hovered, _, cx| {
                                if *hovered && view.selected != index {
                                    view.selected = index;
                                    cx.notify();
                                }
                            }))
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.trigger(index, window, cx)
                            }))
                            .into_any_element()
                    }
                }
            }))
    }
}

pub(super) fn show(cursor_x: i32, cursor_y: i32, cx: &mut App) {
    let (handle, view) = if let Some(TrayMenuHost(handle, view)) = cx.try_global::<TrayMenuHost>() {
        (*handle, view.clone())
    } else {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(MENU_WIDTH), px(320.)),
                cx,
            ))),
            titlebar: None,
            kind: WindowKind::PopUp,
            show: false,
            is_resizable: false,
            is_minimizable: false,
            window_background: WindowBackgroundAppearance::Blurred,
            ..Default::default()
        };
        let Ok((handle, entity)) = WindowHost::open(options, Mode::Passive, cx, |window, cx| {
            cx.new(|cx| TrayMenu::new(window, cx))
        }) else {
            return;
        };
        let weak = entity.downgrade();
        cx.set_global(TrayMenuHost(handle, weak.clone()));
        (handle, weak)
    };
    let _ = handle.update(cx, |_, window, cx| {
        let height = view
            .update(cx, |menu, cx| {
                menu.refresh(cx);
                menu.focus.focus(window, cx);
                menu.estimated_height()
            })
            .unwrap_or(320.);
        if let Err(error) =
            platform::place_popup_near_mouse(window, cursor_x, cursor_y, MENU_WIDTH, height)
        {
            eprintln!("Could not place tray menu: {error}");
        }
        WindowHost::show(window, cx);
        // GPUI's first activation reapplies the placement saved at window creation.
        // Use native popup activation to retain the menu's measured bounds.
        platform::engage_popup(window);
    });
}
