//! A separate popup keeps the full menu outside the narrow edge window.
use super::{Mode, WindowHost, cursor, perch, platform};
use crate::screenshots::PinBounds;
use gpui_kit::assets::IconName;
use gpui_kit::component::Icon;
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::io;

struct CapsuleMenu {
    labels: Vec<&'static str>,
    choice: async_channel::Sender<i32>,
    focus: FocusHandle,
    selected: Option<usize>,
    _active: Subscription,
}

impl CapsuleMenu {
    fn finish(&self, value: i32, window: &mut Window) {
        if self.choice.try_send(value).is_ok() {
            window.remove_window();
        }
    }
}

impl Render for CapsuleMenu {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let g = perch::glass(cx);
        let master = self.labels.len() == 6;
        let icons = if master {
            [
                IconName::Plus,
                IconName::Clipboard,
                IconName::StickyNote,
                IconName::LayoutGrid,
                IconName::Pin,
                IconName::EyeOff,
            ]
        } else {
            [
                IconName::PanelRight,
                IconName::Pencil,
                IconName::Pin,
                IconName::X,
                IconName::Trash,
                IconName::Ellipsis,
            ]
        };
        let mut menu = div()
            .size_full()
            .rounded(px(20.))
            .overflow_hidden()
            .p_2()
            .flex()
            .flex_col()
            .text_color(g.ink)
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|v, e: &KeyDownEvent, w, cx| {
                let n = v.labels.len();
                match e.keystroke.key.as_str() {
                    "escape" => v.finish(0, w),
                    "up" => v.selected = Some((v.selected.unwrap_or(0) + n - 1) % n),
                    "down" => v.selected = Some(v.selected.map_or(0, |j| (j + 1) % n)),
                    "enter" => {
                        if let Some(j) = v.selected {
                            v.finish(j as i32 + 1, w)
                        }
                    }
                    _ => return,
                }
                cx.stop_propagation();
                w.prevent_default();
                cx.notify();
            }));
        for (i, &label) in self.labels.iter().enumerate() {
            let selected = self.selected == Some(i);
            if (master && (i == 2 || i == 4)) || (!master && i == 3) {
                menu = menu.child(div().h(px(1.)).my_1().bg(g.line));
            }
            menu = menu.child(
                div()
                    .id(("capsule-choice", i))
                    .role(Role::Button)
                    .aria_label(label)
                    .flex()
                    .items_center()
                    .gap_2()
                    .h(px(35.))
                    .flex_shrink_0()
                    .px_2()
                    .rounded(px(10.))
                    .cursor_pointer()
                    .text_sm()
                    .when(selected, |d| d.bg(g.selected))
                    .child(
                        Icon::new(icons[i].clone())
                            .size(px(15.))
                            .text_color(if selected { g.accent } else { g.muted }),
                    )
                    .child(label)
                    .on_hover(cx.listener(move |v, over: &bool, _, cx| {
                        if *over {
                            v.selected = Some(i);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |v, _, w, _| v.finish(i as i32 + 1, w))),
            );
        }
        menu
    }
}

pub(super) async fn choose(cx: &mut AsyncApp, labels: &[&'static str]) -> io::Result<i32> {
    let (x, y) = cursor();
    let monitor = platform::host::cursor_monitor().ok_or_else(|| io::Error::other("No display"))?;
    let work = monitor.work;
    let scale = platform::launcher_position::Monitor::read(monitor.display)?.scale;
    let width = (244. * scale).round() as i32;
    let height = (if labels.len() == 6 {
        248.0f32
    } else {
        205.0f32
    } * scale)
        .round() as i32;
    let bounds = PinBounds {
        width,
        height,
        x: if x + width > work.right {
            (x - width - 8).max(work.left)
        } else {
            x
        },
        y: (y - height / 2).clamp(work.top, (work.bottom - height).max(work.top)),
    };
    let (send, rx) = async_channel::bounded(1);
    let choices = labels.to_vec();
    cx.update(move |cx| -> io::Result<()> {
        let options = WindowOptions {
            titlebar: None,
            kind: WindowKind::PopUp,
            show: false,
            is_resizable: false,
            window_background: WindowBackgroundAppearance::MicaBackdrop,
            display_id: Some(monitor.display),
            ..Default::default()
        };
        let (handle, entity) = WindowHost::open_perch(options, Mode::Activate, cx, |window, cx| {
            window.set_window_title(crate::i18n::tr("便签操作", "Note actions"));
            cx.new(|cx| {
                let active =
                    cx.observe_window_activation(window, |menu: &mut CapsuleMenu, window, _| {
                        if !window.is_window_active() {
                            menu.finish(0, window)
                        }
                    });
                CapsuleMenu {
                    labels: choices,
                    choice: send,
                    selected: None,
                    focus: cx.focus_handle(),
                    _active: active,
                }
            })
        })
        .map_err(io::Error::other)?;
        handle
            .update(cx, |_, window, cx| {
                if let Err(e) = platform::set_pin_bounds(window, bounds, true) {
                    window.remove_window();
                    return Err(e);
                }
                window.bounds_changed(cx);
                WindowHost::show(window, cx);
                let focus = entity.read(cx).focus.clone();
                focus.focus(window, cx);
                Ok(())
            })
            .map_err(|e| io::Error::other(e.to_string()))?
    })?;
    Ok(rx.recv().await.unwrap_or(0))
}
