use super::{Mode, WindowHost, desktop_cards_view::note_visibility};
use crate::desktop_cards::NoteVisibility;
use crate::i18n::tr;
use crate::{
    clipboard,
    notes::service::{CardNote, Command},
    notes::{self, Attachment, Note},
    platform,
    screenshots::PinBounds,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::Disableable;
use gpui_kit::component::{
    ActiveTheme, Sizable,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputHitArea, InputState, Textarea, TextareaState, default_context_menu},
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::{
    collections::HashMap,
    sync::{Arc, atomic::AtomicI64},
    time::{Duration, Instant},
};

actions!(pane, [EditCard, CopyCard, PinCard, FoldCard, CloseCard]);

impl Render for Card {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let editing = editing(self.id, cx);
        let accent = cx.theme().primary;
        let radius = cx.theme().window_radius;
        let attention = self.attention_active.then_some(self.attention_seq);
        let pinned = self.topmost;
        let viewport = window.viewport_size();
        let content_width = (f32::from(viewport.width) - 26.0).max(80.0);
        let edit_images_max_h = (f32::from(viewport.height) * 0.55).max(120.0);
        let images = self.render_images(content_width, cx);
        let has_images = !images.is_empty();
        let input = if editing {
            &self.body
        } else {
            &self.display_body
        };
        if !editing && input.read(cx).value() != self.body.read(cx).value() {
            let value = self.body.read(cx).value();
            input.update(cx, |display, cx| display.set_value(value, window, cx));
        }
        let menu_input = input.downgrade();
        let inner = div()
            .on_action(cx.listener(|card, _: &EditCard, window, cx| card.begin_edit(window, cx)))
            .on_action(cx.listener(|card, _: &CopyCard, window, cx| {
                if let Err(error) =
                    platform::clipboard::write_text(window, card.body.read(cx).value().to_string())
                {
                    platform::startup_error(error.to_string(), cx).detach();
                }
            }))
            .on_action(cx.listener(|card, _: &PinCard, window, cx| card.toggle_topmost(window, cx)))
            .on_action(
                cx.listener(|card, _: &FoldCard, _, cx| card.detach_card(Some(usize::MAX), cx)),
            )
            .on_action(cx.listener(|card, _: &CloseCard, _, cx| card.unpin(cx)))
            .capture_action(
                cx.listener(move |card, _: &gpui_kit::base::input::Paste, _, cx| {
                    if !editing {
                        return;
                    }
                    match platform::clipboard::current_image() {
                        Ok(Some(bytes)) => {
                            card.save(true, Some(bytes), cx).detach();
                            cx.stop_propagation();
                        }
                        Ok(None) => {}
                        Err(error) => {
                            card.error = Some(error.to_string());
                            cx.notify();
                            cx.stop_propagation();
                        }
                    }
                }),
            )
            .capture_key_down(cx.listener(move |card, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if key.key == "w" && key.modifiers.control {
                    card.detach_card(Some(usize::MAX), cx);
                } else if key.key == "escape" && editing {
                    card.end_edit(cx);
                } else if editing && key.modifiers.control && key.key == "s" {
                    card.save(true, None, cx).detach();
                } else if editing && key.key.eq_ignore_ascii_case("v") && key.modifiers.control {
                    match platform::clipboard::current_image() {
                        Ok(Some(bytes)) => card.save(true, Some(bytes), cx).detach(),
                        Ok(None) => return,
                        Err(error) => {
                            card.error = Some(error.to_string());
                            cx.notify();
                        }
                    }
                } else {
                    return;
                }
                window.prevent_default();
                cx.stop_propagation();
            }))
            .on_mouse_move(cx.listener(|card, event: &MouseMoveEvent, window, cx| {
                let Some((start, moving)) = card.press else {
                    return;
                };
                if !event.dragging() {
                    card.press = None;
                    card.press_title = false;
                    return;
                }
                let delta = event.position - start;
                if !moving {
                    if f32::from(delta.x).hypot(f32::from(delta.y)) <= 5. {
                        return;
                    }
                    card.press = Some((start, true));
                    super::note_capsules::watch_card(card.id, cx);
                }
                let scale = window.scale_factor();
                if let Err(error) = platform::pin_bounds(window).and_then(|mut bounds| {
                    bounds.x += (f32::from(delta.x) * scale).round() as i32;
                    bounds.y += (f32::from(delta.y) * scale).round() as i32;
                    platform::set_pin_bounds(
                        window,
                        bounds,
                        card.topmost && super::desktop_cards_view::cards_topmost(bounds, cx),
                    )
                }) {
                    card.press = None;
                    platform::startup_error(error.to_string(), cx).detach();
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|card, _, window, cx| {
                    let click_title = card
                        .press
                        .take()
                        .filter(|(_, moving)| !*moving && card.press_title)
                        .map(|(point, _)| point);
                    card.press_title = false;
                    if let Some(point) = click_title
                        && self::editing(card.id, cx)
                        && !card.renaming
                    {
                        card.begin_rename(Some(point), window, cx);
                    }
                }),
            )
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .capture_any_mouse_down(
                cx.listener(move |card, event: &MouseDownEvent, window, cx| {
                    if !editing && event.button == MouseButton::Left {
                        card.press(event, window, cx);
                    }
                }),
            )
            .when(editing, |pane| {
                pane.child(
                    div()
                        .id("desktop-note-header")
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .px(px(12.))
                        .pt(px(12.))
                        .pb(px(0.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .when(self.renaming, |d| {
                                    let theme = cx.theme();
                                    let focused =
                                        self.title_input.read(cx).focus_handle(cx).is_focused(window);
                                    d.ml(px(-5.)).child(
                                        Input::new(&self.title_input)
                                            .bordered(false)
                                            .border_1()
                                            .px(px(4.))
                                            .border_color(if focused {
                                                theme.ring
                                            } else {
                                                theme.input
                                            }),
                                    )
                                })
                                .when(!self.renaming, |d| {
                                    d.py_1()
                                        .truncate()
                                        .on_mouse_down(
                                            MouseButton::Left,
                                            cx.listener(|card, event: &MouseDownEvent, window, cx| {
                                                card.press_title_bar(event, window, cx);
                                            }),
                                        )
                                        .child(if self.title.trim().is_empty() {
                                            tr("未命名便签", "Untitled note").to_string()
                                        } else {
                                            self.title.clone()
                                        })
                                }),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .child(
                                    Button::new("edit-desktop-note")
                                        .icon(IconName::Check)
                                        .ghost()
                                        .tooltip(tr("完成编辑", "Finish editing"))
                                        .accessibility_label(tr("完成编辑", "Finish editing"))
                                        .on_click(cx.listener(|card, _, _, cx| {
                                            card.end_edit(cx);
                                        })),
                                )
                                .child(
                                    Button::new("pin-desktop-note")
                                        .icon(IconName::Pin)
                                        .when(!pinned, |b| b.ghost())
                                        .when(pinned, |b| b.primary())
                                        .tooltip(tr("窗口置顶", "Always on top"))
                                        .accessibility_label(tr("窗口置顶", "Always on top"))
                                        .on_click(cx.listener(|card, _, window, cx| {
                                            card.toggle_topmost(window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("fold-desktop-note")
                                        .icon(IconName::ChevronRight)
                                        .ghost()
                                        .disabled(self.draft_id.is_some() || self.closing)
                                        .tooltip(tr("折叠为边缘胶囊", "Fold to edge capsule"))
                                        .accessibility_label(tr(
                                            "折叠为边缘胶囊",
                                            "Fold to edge capsule",
                                        ))
                                        .on_click(cx.listener(|card, _, _, cx| {
                                            card.detach_card(Some(usize::MAX), cx);
                                        })),
                                )
                                .child(
                                    Button::new("unpin-desktop-note")
                                        .icon(IconName::X)
                                        .ghost()
                                        .tooltip(tr("取消固定便签", "Unpin note"))
                                        .accessibility_label(tr("取消固定便签", "Unpin note"))
                                        .on_click(cx.listener(|card, _, _, cx| card.unpin(cx))),
                                ),
                        ),
                )
            })
            .when(!images.is_empty(), |pane| {
                pane.child(
                    div()
                        .id("desktop-note-images")
                        .px(px(12.))
                        .pt(if editing { px(8.) } else { px(12.) })
                        .max_h(px(edit_images_max_h))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .children(images),
                )
            })
            .child(
                div()
                    .id("desktop-note-body")
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .child(
                        Textarea::new(input)
                            .size_full()
                            .readonly(!editing || self.closing)
                            .appearance(false)
                            .text_size(px(16.))
                            .line_height(px(26.))
                            .px(px(2.))
                            .pt(if editing || has_images {
                                px(0.)
                            } else {
                                px(4.)
                            })
                            .pb(px(4.))
                            .context_menu(move |menu, _, cx| {
                                let Some(input) = menu_input.upgrade() else {
                                    return menu;
                                };
                                let menu = default_context_menu(
                                    menu,
                                    input.read(cx).context_menu_capabilities(),
                                );
                                let menu = if editing {
                                    menu
                                } else {
                                    menu.menu(tr("编辑", "Edit"), Box::new(EditCard))
                                };
                                menu.separator()
                                    .menu(tr("复制全文", "Copy all"), Box::new(CopyCard))
                                    .separator()
                                    .menu_with_check(
                                        tr("窗口置顶", "Always on top"),
                                        pinned,
                                        Box::new(PinCard),
                                    )
                                    .menu(tr("折叠回胶囊", "Fold into capsule"), Box::new(FoldCard))
                                    .menu(
                                        tr("关闭桌面便签", "Close desktop note"),
                                        Box::new(CloseCard),
                                    )
                            }),
                    ),
            )
            .when_some(self.error.clone(), |element, error| {
                element.child(div().px(px(8.)).pb(px(4.)).text_xs().child(error))
            });
        match attention {
            Some(seq) => inner
                .with_animation(
                    ("note-card-attention", seq),
                    Animation::new(Duration::from_millis(420)),
                    move |el, delta| {
                        let peak = if delta < 0.25 {
                            delta / 0.25
                        } else {
                            (1.0 - (delta - 0.25) / 0.75).max(0.0)
                        };
                        el.rounded(radius)
                            .border(px(2.5 * peak))
                            .border_color(accent.alpha(0.95 * peak))
                            .bg(accent.alpha(0.14 * peak))
                    },
                )
                .into_any_element(),
            None => inner.into_any_element(),
        }
    }
}
struct Entry {
    handle: AnyWindowHandle,
    view: WeakEntity<Card>,
    editor: Entity<TextareaState>,
    editing: bool,
}

struct Cards(HashMap<i64, Entry>);
pub(super) fn sync_visibility(user_toggle: bool, cx: &mut App) {
    let entries: Vec<_> = cx
        .global::<Cards>()
        .0
        .values()
        .map(|entry| (entry.handle, entry.view.clone()))
        .collect();
    for (handle, view) in entries {
        let _ = handle.update(cx, |_, window, cx| {
            let _ = view.update(cx, |card, cx| {
                if card.closing {
                    return;
                }
                let Some(bounds) = card.bounds else { return };
                let visibility = note_visibility(bounds, cx);
                if visibility == NoteVisibility::Visible {
                    if user_toggle {
                        super::desktop_cards_view::show_card(window, cx);
                    } else if card.hidden_for_fullscreen {
                        platform::show(window, false);
                    }
                    card.hidden_for_fullscreen = false;
                    return;
                }
                if editing(card.id, cx) {
                    card.end_edit(cx);
                }
                let visible = platform::visible(window);
                card.hidden_for_fullscreen = visibility == NoteVisibility::Fullscreen
                    && (user_toggle
                        || card.hidden_for_fullscreen
                        || (visible && !super::desktop_cards_view::is_minimized(window)));
                if visible && (user_toggle || card.hidden_for_fullscreen) {
                    WindowHost::hide(window, cx, false);
                }
            });
        });
    }
}

pub(super) fn show_all(cx: &mut App) {
    if super::desktop_cards_view::cards_hidden(cx) {
        super::desktop_cards_view::toggle_cards(cx);
    } else {
        sync_visibility(true, cx);
    }
}

pub(super) fn edit_body(id: i64, cx: &mut App) {
    if let Some(entry) = cx.global::<Cards>().0.get(&id) {
        let (handle, view) = (entry.handle, entry.view.clone());
        let _ = handle.update(cx, |_, window, cx| {
            let _ = view.update(cx, |card, cx| card.begin_edit(window, cx));
        });
    }
}
fn note_window_title(id: i64, title: &str) -> String {
    let trimmed = title.trim();
    if !trimmed.is_empty() {
        trimmed.to_string()
    } else if id > 0 {
        crate::i18n::tr_format!("便签 #{}", "Note #{}", id)
    } else {
        crate::i18n::tr("新建便签", "New note").to_string()
    }
}

pub(crate) fn sync_title(id: i64, title: String, cx: &mut App) {
    if let Some(entry) = cx.global::<Cards>().0.get(&id) {
        let (handle, view) = (entry.handle, entry.view.clone());
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, cx| {
                let _ = view.update(cx, |card, cx| {
                    if !card.title_dirty && !card.renaming && card.title != title {
                        card.title = title.clone();
                        card.title_input
                            .update(cx, |input, cx| input.set_value(title, window, cx));
                        window.set_window_title(&note_window_title(card.id, &card.title));
                        cx.notify();
                    }
                });
            });
        });
    }
}

pub(super) fn refresh_after_sync(notes: &[Note], cx: &mut App) {
    let cards: Vec<_> = cx
        .global::<Cards>()
        .0
        .iter()
        .filter(|(id, _)| **id > 0)
        .map(|(id, entry)| (*id, entry.handle, entry.view.clone()))
        .collect();
    for (id, handle, view) in cards {
        let note = notes.iter().find(|note| note.id == id).cloned();
        let _ = handle.update(cx, |_, window, cx| {
            let _ = view.update(cx, |card, cx| {
                if editing(id, cx)
                    || card.title_dirty
                    || card.pending_body.is_some()
                    || card.save_failed
                {
                    return;
                }
                match note {
                    Some(note) => {
                        card.title = note.draft.title.clone();
                        card.title_input.update(cx, |input, cx| {
                            input.set_value(note.draft.title, window, cx);
                        });
                        card.last_body = note.draft.body.clone();
                        card.body
                            .update(cx, |body, cx| body.set_value(note.draft.body, window, cx));
                        window.set_window_title(&note_window_title(id, &card.title));
                        super::note_capsules::refresh_note(id, cx);
                    }
                    None => {
                        cx.defer(move |cx| {
                            close(id, cx);
                            super::note_capsules::remove_from_queue(id, cx);
                        });
                    }
                }
                cx.notify();
            });
        });
    }
}
pub(super) fn collect(id: Option<i64>, slot: usize, cx: &mut App) {
    let entries: Vec<_> = cx
        .global::<Cards>()
        .0
        .iter()
        .filter(|(key, _)| id.is_none_or(|id| id == **key))
        .map(|(_, entry)| entry.view.clone())
        .collect();
    for entry in entries {
        let _ = entry.update(cx, |card, cx| card.detach_card(Some(slot), cx));
    }
}
impl Global for Cards {}

pub(super) fn install(cx: &mut App) {
    cx.set_global(Cards(HashMap::new()));
    cx.on_window_closed(|cx, window| {
        cx.global_mut::<Cards>()
            .0
            .retain(|_, card| card.handle.window_id() != window);
    })
    .detach();
}

pub(crate) fn attachment_error(id: i64, message: String, cx: &mut App) {
    if let Some(view) = cx
        .global::<Cards>()
        .0
        .get(&id)
        .map(|entry| entry.view.clone())
    {
        let _ = view.update(cx, |card, cx| {
            card.error = Some(message);
            cx.notify();
        });
    }
}

pub(crate) fn update_attachments(id: i64, items: &[Attachment], cx: &mut App) {
    if let Some(view) = cx
        .global::<Cards>()
        .0
        .get(&id)
        .map(|entry| entry.view.clone())
    {
        let _ = view.update(cx, |card, cx| {
            let items = items.to_vec();
            let job = cx.background_spawn(async move {
                items
                    .into_iter()
                    .map(|item| {
                        let aspect = image_aspect(&item.path);
                        (item, aspect)
                    })
                    .collect::<Vec<_>>()
            });
            card.attachment_load = Some(cx.spawn(async move |view, cx| {
                let attachments = job.await;
                let _ = view.update(cx, |card, cx| {
                    card.attachments = attachments;
                    cx.notify();
                });
            }));
        });
    }
}

pub(crate) fn editor(id: i64, cx: &App) -> Option<Entity<TextareaState>> {
    cx.global::<Cards>()
        .0
        .get(&id)
        .map(|entry| entry.editor.clone())
}

pub(crate) fn editing(id: i64, cx: &App) -> bool {
    cx.global::<Cards>()
        .0
        .get(&id)
        .is_some_and(|card| card.editing)
}

pub(crate) fn edit_in_manager(id: i64, cx: &mut App) {
    let card = cx
        .global::<Cards>()
        .0
        .get(&id)
        .map(|entry| entry.view.clone());
    if let Some(card) = card {
        let _ = card.update(cx, |card, cx| card.end_edit(cx));
    }
}

pub(super) fn is_visible(id: i64, cx: &App) -> bool {
    cx.global::<Cards>()
        .0
        .get(&id)
        .and_then(|entry| entry.view.upgrade())
        .and_then(|view| view.read(cx).bounds)
        .is_some_and(|bounds| note_visibility(bounds, cx) == NoteVisibility::Visible)
}

pub(super) fn has_card(id: i64, cx: &App) -> bool {
    cx.global::<Cards>().0.contains_key(&id)
}

pub(super) fn set_topmost(id: i64, topmost: bool, cx: &mut App) {
    if let Some(view) = cx
        .global::<Cards>()
        .0
        .get(&id)
        .map(|entry| entry.view.clone())
    {
        let _ = view.update(cx, |card, cx| {
            card.topmost = topmost;
            cx.notify();
        });
    }
    super::desktop_cards_view::set_card_topmost(
        &crate::desktop_cards::CardKind::Note { id }.key(),
        topmost,
        cx,
    );
}

pub(super) fn bring_all_to_front(cx: &mut App) {
    if super::desktop_cards_view::cards_hidden(cx) {
        return;
    }
    let entries: Vec<_> = cx
        .global::<Cards>()
        .0
        .iter()
        .map(|(&id, entry)| (id, entry.handle))
        .collect();
    let mut normal = Vec::new();
    let mut topmost = Vec::new();
    for (id, handle) in entries {
        let pinned = id < 0 || super::note_capsules::is_topmost(id, cx);
        if pinned {
            topmost.push((id, handle));
        } else {
            normal.push((id, handle));
        }
    }
    for (id, handle) in normal.into_iter().chain(topmost) {
        let _ = handle.update(cx, |_, window, cx| {
            if !platform::visible(window) {
                return;
            }
            if let Ok(bounds) = platform::pin_bounds(window) {
                let effective = if id > 0 {
                    super::desktop_cards_view::effective_topmost(
                        &crate::desktop_cards::CardKind::Note { id }.key(),
                        bounds,
                        cx,
                    )
                } else {
                    super::desktop_cards_view::cards_topmost(bounds, cx)
                };
                let _ = platform::host::bring_to_front(window, effective);
            }
        });
    }
}

pub(super) fn fold(id: i64, cx: &mut App) {
    if let Some(view) = cx
        .global::<Cards>()
        .0
        .get(&id)
        .map(|entry| entry.view.clone())
    {
        let _ = view.update(cx, |card, cx| card.detach_card(Some(usize::MAX), cx));
    }
}

pub(super) fn move_to(id: i64, bounds: PinBounds, cx: &mut App) -> bool {
    let Some(handle) = cx.global::<Cards>().0.get(&id).map(|entry| entry.handle) else {
        return false;
    };
    let _ = handle.update(cx, |_, window, cx| {
        if let Ok(bounds) = platform::recover_pin_bounds(bounds) {
            let topmost = super::desktop_cards_view::effective_topmost(
                &crate::desktop_cards::CardKind::Note { id }.key(),
                bounds,
                cx,
            );
            if platform::set_pin_bounds(window, bounds, topmost).is_ok() {
                window.bounds_changed(cx);
            }
        }
    });
    focus(id, cx)
}

pub(crate) fn close(id: i64, cx: &mut App) {
    if let Some(entry) = cx.global_mut::<Cards>().0.remove(&id) {
        let _ = entry
            .handle
            .update(cx, |_, window, _| window.remove_window());
    }
    if id > 0 {
        super::desktop_cards_view::remove_card(
            &crate::desktop_cards::CardKind::Note { id }.key(),
            cx,
        );
    }
    super::note_capsules::notify_changed(cx);
}

pub(super) fn unpin(id: i64, cx: &mut App) -> Result<(), String> {
    let card = cx
        .global::<Cards>()
        .0
        .get(&id)
        .ok_or("The note card is unavailable")?
        .view
        .clone();
    card.update(cx, |card, cx| card.unpin(cx))
        .map_err(|error| error.to_string())
}

pub(super) fn new_draft(
    commands: async_channel::Sender<Command>,
    bounds: Option<PinBounds>,
    body: String,
    cx: &mut App,
) -> Result<(), String> {
    // Negative keys identify unpersisted cards within this process.
    let id = cx
        .global::<Cards>()
        .0
        .keys()
        .copied()
        .filter(|id| *id < 0)
        .min()
        .unwrap_or(0)
        - 1;
    display(
        Note {
            id,
            draft: crate::notes::Draft {
                body,
                ..Default::default()
            },
        },
        None,
        bounds,
        commands,
        cx,
    )
}

pub(super) fn highlight(id: i64, cx: &mut App) {
    if let Some(view) = cx
        .global::<Cards>()
        .0
        .get(&id)
        .map(|entry| entry.view.clone())
    {
        let _ = view.update(cx, |card, cx| card.trigger_attention(cx));
    }
}

pub(super) fn focus(id: i64, cx: &mut App) -> bool {
    let Some(handle) = cx.global::<Cards>().0.get(&id).map(|entry| entry.handle) else {
        return false;
    };
    if super::desktop_cards_view::cards_hidden(cx) {
        super::desktop_cards_view::toggle_cards(cx);
    }
    handle
        .update(cx, |_, window, cx| {
            if is_visible(id, cx) {
                platform::show(window, false);
                platform::bring_to_front(window);
                platform::engage_popup(window);
            }
        })
        .is_ok()
}

pub(crate) fn display(
    note: Note,
    shared: Option<Entity<TextareaState>>,
    bounds: Option<PinBounds>,
    commands: async_channel::Sender<Command>,
    cx: &mut App,
) -> Result<(), String> {
    if let Some(entry) = cx.global::<Cards>().0.get(&note.id) {
        return entry
            .handle
            .update(cx, |_, window, cx| {
                super::desktop_cards_view::show_card(window, cx);
            })
            .map_err(|error| error.to_string());
    }
    let id = note.id;
    if id < 0 && super::desktop_cards_view::cards_hidden(cx) {
        super::desktop_cards_view::toggle_cards(cx);
    }
    let pinned = id < 0 || super::note_capsules::is_topmost(id, cx);
    let options = WindowOptions {
        kind: if pinned {
            WindowKind::PopUp
        } else {
            WindowKind::Normal
        },
        is_resizable: true,
        is_minimizable: !pinned,
        titlebar: None,
        show: false,
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(300.), px(240.)),
            cx,
        ))),
        window_min_size: Some(size(px(210.), px(150.))),
        window_background: WindowBackgroundAppearance::MicaBackdrop,
        ..Default::default()
    };
    let (handle, view) = WindowHost::open(options, Mode::Card, cx, |window, cx| {
        window.set_window_title(&note_window_title(id, &note.draft.title));
        cx.new(|cx| {
            let body = shared.unwrap_or_else(|| {
                cx.new(|cx| {
                    let mut editor =
                        TextareaState::new(window, cx).placeholder(crate::i18n::tr("便签", "Note"));
                    editor.set_value(note.draft.body.clone(), window, cx);
                    editor
                })
            });
            let changed = cx.subscribe(&body, |card: &mut Card, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::Change) && editing(card.id, cx) {
                    card.schedule(cx);
                }
            });
            let observe = cx.observe(&body, |_, _, cx| cx.notify());
            let title_input = cx.new(|cx| {
                let mut input =
                    InputState::new(window, cx).placeholder(crate::i18n::tr("标题", "Title"));
                input.set_value(note.draft.title.clone(), window, cx);
                input
            });
            let title_changed = cx.subscribe_in(
                &title_input,
                window,
                |card: &mut Card, input, event: &InputEvent, window, cx| {
                    if !card.renaming {
                        return;
                    }
                    match event {
                        InputEvent::Change => {
                            card.title = input.read(cx).value().to_string();
                            card.title_dirty = true;
                            window.set_window_title(&note_window_title(card.id, &card.title));
                            card.schedule(cx);
                        }
                        InputEvent::PressEnter { .. } => {
                            card.renaming = false;
                            card.save(true, None, cx).detach();
                            card.body.update(cx, |body, cx| body.focus(window, cx));
                            cx.notify();
                        }
                        InputEvent::Blur => {
                            card.renaming = false;
                            card.save(false, None, cx).detach();
                            cx.notify();
                        }
                        _ => (),
                    }
                },
            );
            let display_body = cx.new(|cx| {
                let mut display = TextareaState::new(window, cx);
                display.set_value(note.draft.body.clone(), window, cx);
                display
            });
            let activation = cx.observe_window_activation(window, |card: &mut Card, window, cx| {
                if !window.is_window_active() && !card.closing && editing(card.id, cx) {
                    card.end_edit(cx);
                }
            });
            Card {
                display_body,
                title_input,
                renaming: false,
                title_dirty: false,
                press: None,
                press_title: false,
                _title_changed: title_changed,
                _activation: activation,
                id,
                draft_id: (id < 0).then(|| Arc::new(AtomicI64::new(0))),
                bounds: None,
                title: note.draft.title,
                hidden_for_fullscreen: false,
                last_body: note.draft.body,
                pending_body: None,
                save_revision: 0,
                save_failed: false,
                closing: false,
                topmost: pinned,
                attachments: Vec::new(),
                attachment_load: None,
                body,
                commands,
                delay: None,
                last_checkpoint: None,
                error: None,
                _changed: changed,
                _observe: observe,
                bounds_listener: None,
                attention_seq: 0,
                attention_active: false,
                attention_clear: None,
            }
        })
    })?;
    let editor = view.read(cx).body.clone();
    let close_card = view.downgrade();
    let placed = handle.update(cx, |_, window, cx| {
        window.on_window_should_close(cx, move |_, cx| {
            let _ = close_card.update(cx, |card, cx| card.detach_card(Some(usize::MAX), cx));
            false
        });
        let bounds = match bounds {
            Some(bounds) => platform::recover_pin_bounds(bounds)?,
            None => platform::pin_bounds(window)?,
        };
        let topmost = pinned && super::desktop_cards_view::cards_topmost(bounds, cx);
        platform::set_taskbar_visible(window, !pinned)?;
        platform::set_pin_bounds(window, bounds, topmost)?;
        window.bounds_changed(cx);
        view.update(cx, |card, cx| {
            card.layout(Some(bounds), window, cx);
            if id > 0 {
                card.load_attachments(cx);
            }
            card.bounds_listener =
                Some(cx.observe_window_bounds(
                    window,
                    |card, window, cx| match platform::pin_bounds(window) {
                        Ok(bounds) => card.layout(Some(bounds), window, cx),
                        Err(error) => {
                            card.error = Some(error.to_string());
                            cx.notify();
                        }
                    },
                ));
        });
        if note_visibility(bounds, cx) == NoteVisibility::Fullscreen {
            view.update(cx, |card, _| card.hidden_for_fullscreen = true);
        } else {
            super::desktop_cards_view::show_card(window, cx);
        }
        Ok::<_, std::io::Error>(())
    });
    if let Err(error) = placed
        .map_err(|error| error.to_string())
        .and_then(|result| result.map_err(|error| error.to_string()))
    {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        return Err(error);
    }
    let edit_draft = id < 0 && !view.read(cx).hidden_for_fullscreen;
    cx.global_mut::<Cards>().0.insert(
        id,
        Entry {
            handle,
            view: view.downgrade(),
            editor,
            editing: edit_draft,
        },
    );
    if id > 0 {
        let saved_bounds = view.read(cx).bounds;
        cx.defer(move |cx| super::note_capsules::track_note(id, saved_bounds, cx));
    }
    if edit_draft {
        handle
            .update(cx, |_, window, cx| {
                // First GPUI activation would restore the centered startup bounds.
                platform::show(window, false);
                platform::engage_popup(window);
                view.read(cx)
                    .body
                    .clone()
                    .update(cx, |body, cx| body.focus(window, cx));
            })
            .map_err(|error| error.to_string())?;
    }
    Ok(())
}

type SaveTask = Task<crate::storage::Result<Option<i64>>>;

pub(crate) async fn flush_for_quit(cards: Vec<SaveTask>) -> crate::storage::Result<()> {
    let mut result = Ok(());
    for save in cards {
        result = result.and(save.await.map(|_| ()));
    }
    result
}

pub(crate) fn drafts(cx: &mut App) -> Vec<SaveTask> {
    let cards: Vec<_> = cx
        .global::<Cards>()
        .0
        .values()
        .map(|entry| (entry.editing, entry.view.clone()))
        .collect();
    cards
        .into_iter()
        .filter_map(|(editing, view)| {
            view.update(cx, |card, cx| {
                (editing || card.title_dirty || card.pending_body.is_some() || card.save_failed)
                    .then(|| card.save(true, None, cx))
            })
            .ok()
            .flatten()
        })
        .collect()
}

struct Card {
    id: i64,
    draft_id: Option<Arc<AtomicI64>>,
    bounds: Option<PinBounds>,
    title: String,
    title_input: Entity<InputState>,
    renaming: bool,
    title_dirty: bool,
    hidden_for_fullscreen: bool,
    display_body: Entity<TextareaState>,
    press: Option<(Point<Pixels>, bool)>,
    press_title: bool,
    _title_changed: Subscription,
    _activation: Subscription,
    body: Entity<TextareaState>,
    last_body: String,
    pending_body: Option<String>,
    save_revision: u64,
    save_failed: bool,
    closing: bool,
    topmost: bool,
    attachments: Vec<(Attachment, Option<f32>)>,
    attachment_load: Option<Task<()>>,
    commands: async_channel::Sender<Command>,
    delay: Option<Task<()>>,
    last_checkpoint: Option<Instant>,
    error: Option<String>,
    _changed: Subscription,
    _observe: Subscription,
    bounds_listener: Option<Subscription>,
    attention_seq: u64,
    attention_active: bool,
    attention_clear: Option<Task<()>>,
}

fn image_aspect(path: &std::path::Path) -> Option<f32> {
    if !notes::is_image_attachment(path) {
        return None;
    }
    let (w, h) = image::image_dimensions(path).ok()?;
    (w > 0 && h > 0).then_some(w as f32 / h as f32)
}

impl Card {
    fn toggle_topmost(&mut self, window: &Window, cx: &mut Context<Self>) {
        let next = !self.topmost;
        self.topmost = next;
        if self.id > 0 {
            let id = self.id;
            cx.defer(move |cx| set_topmost(id, next, cx));
        } else {
            let _ = platform::set_taskbar_visible(window, !next);
            if let Ok(bounds) = platform::pin_bounds(window) {
                let _ = platform::host::set_topmost(
                    window,
                    next && super::desktop_cards_view::cards_topmost(bounds, cx),
                );
            }
        }
        cx.notify();
    }

    fn load_attachments(&mut self, cx: &mut Context<Self>) {
        if let Err(error) = self.commands.try_send(Command::LoadAttachments(self.id)) {
            self.error = Some(error.to_string());
            cx.notify();
        }
    }

    fn copy_image(&mut self, path: std::path::PathBuf, window: &Window, cx: &mut Context<Self>) {
        let job = cx.background_spawn(async move {
            platform::clipboard::prepare(clipboard::Content::Image(std::fs::read(path)?))
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = job.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |card, cx| {
                    if let Err(error) =
                        result.and_then(|image| platform::clipboard::write(window, image))
                    {
                        card.error = Some(error.to_string());
                        cx.notify();
                    }
                });
            });
        })
        .detach();
    }

    fn remove_image(&mut self, attachment: Attachment, cx: &mut Context<Self>) {
        if let Err(error) = self
            .commands
            .try_send(Command::RemoveAttachment(self.id, attachment))
        {
            self.error = Some(error.to_string());
            cx.notify();
        }
    }

    fn render_images(&self, content_width: f32, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let border = cx.theme().border;
        let surface = cx.theme().background.opacity(0.82);
        self.attachments
            .iter()
            .filter(|(att, _)| notes::is_image_attachment(&att.path))
            .map(|(att, aspect)| {
                let att_id = att.id;
                let attachment = att.clone();
                let path = att.path.clone();
                let copy_path = path.clone();
                let group = SharedString::from(format!("note-img-{att_id}"));
                let height = aspect
                    .map(|ratio| (content_width / ratio).max(40.0))
                    .unwrap_or(140.0);
                div()
                    .group(group.clone())
                    .relative()
                    .w_full()
                    .rounded(px(4.))
                    .overflow_hidden()
                    .border_1()
                    .border_color(border)
                    .child(
                        img(path)
                            .w_full()
                            .h(px(height))
                            .object_fit(ObjectFit::Contain),
                    )
                    .when(editing(self.id, cx), |image| {
                        image.child(
                            div()
                                .absolute()
                                .top(px(4.))
                                .right(px(4.))
                                .flex()
                                .items_center()
                                .gap(px(2.))
                                .p(px(2.))
                                .rounded(px(4.))
                                .bg(surface)
                                .opacity(0.0)
                                .group_hover(group, |style| style.opacity(1.0))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .child(
                                    Button::new(("note-img-copy", att_id as usize))
                                        .icon(IconName::Copy)
                                        .ghost()
                                        .xsmall()
                                        .tooltip(crate::i18n::tr("复制图片", "Copy image"))
                                        .accessibility_label(crate::i18n::tr(
                                            "复制图片",
                                            "Copy image",
                                        ))
                                        .on_click(cx.listener(move |card, _, window, cx| {
                                            card.copy_image(copy_path.clone(), window, cx);
                                        })),
                                )
                                .child(
                                    Button::new(("note-img-remove", att_id as usize))
                                        .icon(IconName::X)
                                        .ghost()
                                        .xsmall()
                                        .tooltip(crate::i18n::tr("删除图片", "Remove image"))
                                        .accessibility_label(crate::i18n::tr(
                                            "删除图片",
                                            "Remove image",
                                        ))
                                        .on_click(cx.listener(move |card, _, _, cx| {
                                            card.remove_image(attachment.clone(), cx);
                                        })),
                                ),
                        )
                    })
                    .into_any_element()
            })
            .collect()
    }

    fn trigger_attention(&mut self, cx: &mut Context<Self>) {
        self.attention_seq = self.attention_seq.wrapping_add(1);
        let seq = self.attention_seq;
        self.attention_active = true;
        let delay = cx.background_executor().timer(Duration::from_millis(440));
        self.attention_clear = Some(cx.spawn(async move |view, cx| {
            delay.await;
            let _ = view.update(cx, |card, cx| {
                if card.attention_seq == seq {
                    card.attention_active = false;
                    card.attention_clear = None;
                    cx.notify();
                }
            });
        }));
        cx.notify();
    }
    fn press_title_bar(
        &mut self,
        event: &MouseDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.press = None;
        self.press_title = false;
        if event.click_count >= 2 {
            self.begin_rename(Some(event.position), window, cx);
        } else {
            self.press = Some((event.position, false));
            self.press_title = true;
        }
        cx.stop_propagation();
    }

    fn begin_rename(
        &mut self,
        point: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.renaming = true;
        self.title_input
            .update(cx, |input, cx| input.focus(window, cx));
        if let Some(point) = point {
            let view = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = view.update(cx, |card, cx| {
                    if !card.renaming {
                        return;
                    }
                    card.title_input.update(cx, |input, cx| {
                        if let Some(hit) = input.hit_test(point)
                            && let InputHitArea::Text { offset, .. } = hit.area
                        {
                            input.set_selected_range(offset..offset, cx);
                        }
                    });
                });
            });
        }
        cx.notify();
    }

    fn press(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        self.press = None;
        self.press_title = false;
        let display = self.display_body.read(cx);
        let offset = display
            .hit_test(event.position)
            .and_then(|hit| match hit.area {
                InputHitArea::Text { offset, .. } => Some(offset),
                _ => None,
            });
        let on_text = offset.is_some_and(|offset| {
            display
                .range_to_bounds(&(offset..offset))
                .is_some_and(|caret| {
                    event.position.y >= caret.top()
                        && event.position.y <= caret.bottom()
                        && (event.position.x - caret.left()).abs() <= px(16.) / 2.
                })
        });
        if event.click_count == 2 {
            let offset = offset
                .filter(|_| on_text)
                .unwrap_or_else(|| display.value().len());
            self.begin_edit(window, cx);
            self.body
                .update(cx, |input, cx| input.set_selected_range(offset..offset, cx));
            cx.stop_propagation();
        } else if !on_text {
            self.press = Some((event.position, false));
            cx.stop_propagation();
        }
    }

    fn begin_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self
            .bounds
            .is_some_and(|bounds| note_visibility(bounds, cx) == NoteVisibility::Visible)
        {
            return;
        }
        if let Some(entry) = cx.global_mut::<Cards>().0.get_mut(&self.id) {
            entry.editing = true;
        }
        platform::show(window, false);
        platform::engage_popup(window);
        self.body.update(cx, |body, cx| body.focus(window, cx));
        cx.notify();
    }
    fn schedule(&mut self, cx: &mut Context<Self>) {
        let delay = cx
            .background_executor()
            .timer(crate::notes_panel::AUTOSAVE_DELAY);
        self.delay = Some(cx.spawn(async move |view, cx| {
            delay.await;
            let _ = view.update(cx, |view, cx| view.save(false, None, cx).detach());
        }));
    }

    fn save(&mut self, explicit: bool, image: Option<Vec<u8>>, cx: &mut Context<Self>) -> SaveTask {
        self.delay = None;
        let body = self.body.read(cx).value().to_string();
        if !explicit
            && !self.title_dirty
            && body
                == self
                    .pending_body
                    .as_ref()
                    .unwrap_or(&self.last_body)
                    .as_str()
        {
            return Task::ready(Ok((self.id > 0).then_some(self.id)));
        }
        let checkpoint = explicit
            || self
                .last_checkpoint
                .is_none_or(|at| at.elapsed() >= crate::notes_panel::HISTORY_INTERVAL);
        let Some(handle) = cx
            .global::<Cards>()
            .0
            .get(&self.id)
            .map(|entry| entry.handle)
        else {
            return Task::ready(Err(std::io::Error::other("Note card is closed").into()));
        };
        let (send, receive) = async_channel::bounded(1);
        let note = match &self.draft_id {
            Some(saved) => CardNote::Draft(
                saved.clone(),
                self.bounds.expect("card is placed before editing"),
            ),
            None => CardNote::Saved(self.id),
        };
        let title = self.title_dirty.then(|| self.title.clone());
        let has_image = image.is_some();
        if let Err(error) = self.commands.try_send(Command::CardBody(
            note,
            title.clone(),
            body.clone(),
            checkpoint,
            image,
            send,
        )) {
            self.save_failed = true;
            self.error = Some(error.to_string());
            cx.notify();
            return Task::ready(Err(std::io::Error::other(error.to_string()).into()));
        }
        self.save_revision += 1;
        let revision = self.save_revision;
        self.pending_body = Some(body.clone());
        cx.spawn(async move |view, cx| {
            let result: crate::storage::Result<Option<i64>> = receive
                .recv()
                .await
                .map_err(Into::into)
                .and_then(|reply| reply);
            let _ = handle.update(cx, |_, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    if let Ok(Some(id)) = &result
                        && view.id < 0
                    {
                        let cards = &mut cx.global_mut::<Cards>().0;
                        if let Some(entry) = cards.remove(&view.id) {
                            cards.insert(*id, entry);
                        }
                        view.id = *id;
                        view.draft_id = None;
                        window.set_window_title(&note_window_title(view.id, &view.title));
                        view.layout(view.bounds, window, cx);
                        let saved_id = *id;
                        let saved_bounds = view.bounds;
                        cx.defer(move |cx| {
                            super::note_capsules::track_note(saved_id, saved_bounds, cx);
                        });
                    }
                    if result.is_ok() && title.as_ref() == Some(&view.title) {
                        view.title_dirty = false;
                        window.set_window_title(&note_window_title(view.id, &view.title));
                    }
                    if has_image && let Err(error) = &result {
                        platform::startup_error(error.to_string(), cx).detach();
                    }
                    if view.save_revision == revision {
                        view.pending_body = None;
                        view.save_failed = result.is_err();
                        view.error = match &result {
                            Ok(_) => {
                                view.last_body = body;
                                if checkpoint {
                                    view.last_checkpoint = Some(Instant::now());
                                }
                                if view.id > 0 {
                                    let id = view.id;
                                    cx.defer(move |cx| super::note_capsules::refresh_note(id, cx));
                                }
                                None
                            }
                            Err(error) => Some(error.to_string()),
                        };
                    }
                    if has_image && matches!(result, Ok(Some(_))) {
                        view.load_attachments(cx);
                    }
                    cx.notify();
                });
            });
            result
        })
    }

    fn end_edit(&mut self, cx: &mut Context<Self>) {
        self.renaming = false;
        self.press_title = false;
        if editing(self.id, cx) {
            self.save(true, None, cx).detach();
            if let Some(card) = cx.global_mut::<Cards>().0.get_mut(&self.id) {
                card.editing = false;
            }
            self.body.update(cx, |_, cx| cx.notify());
        }
        cx.notify();
    }

    fn layout(&mut self, bounds: Option<PinBounds>, window: &Window, cx: &mut Context<Self>) {
        if bounds.is_some_and(|area| note_visibility(area, cx) == NoteVisibility::Fullscreen)
            != self.hidden_for_fullscreen
        {
            cx.defer(|cx| sync_visibility(false, cx));
        }
        self.bounds = bounds;
        if self.draft_id.is_some() || self.closing {
            return;
        }
        if let Some(bounds) = bounds {
            let title = if self.title.is_empty() {
                crate::i18n::tr_format!("便签 #{}", "Note #{}", self.id)
            } else {
                self.title.clone()
            };
            super::desktop_cards_view::record_card(
                crate::desktop_cards::CardKind::Note { id: self.id },
                title,
                bounds,
                window,
                cx,
            );
        }
        if let Err(error) = self.commands.try_send(Command::CardLayout(self.id, bounds)) {
            self.error = Some(error.to_string());
            cx.notify();
        }
    }

    fn unpin(&mut self, cx: &mut Context<Self>) {
        self.detach_card(None, cx);
    }

    fn detach_card(&mut self, slot: Option<usize>, cx: &mut Context<Self>) {
        if self.closing {
            return;
        }
        self.closing = true;
        self.delay = None;
        let commands = self.commands.clone();
        let id = self.id;
        let save = if id < 0
            || editing(id, cx)
            || self.title_dirty
            || self.pending_body.is_some()
            || self.save_failed
        {
            Some(self.save(true, None, cx))
        } else {
            None
        };
        cx.spawn(async move |view, cx| {
            let result = async {
                let saved = match save {
                    Some(save) => save.await?,
                    None => (id > 0).then_some(id),
                };
                if let Some(saved) = saved {
                    let (reply, receive) = async_channel::bounded(1);
                    commands.send(Command::UnpinCard(saved, reply)).await?;
                    receive.recv().await??;
                }
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(saved.unwrap_or(id))
            }
            .await;
            let _ = view.update(cx, |view, cx| {
                let bounds = view.bounds;
                match result {
                    Ok(id) => cx.defer(move |cx| {
                        close(id, cx);
                        if let Some(index) = slot
                            && id > 0
                        {
                            super::note_capsules::fold_note(id, index, bounds, cx);
                        } else if id > 0 {
                            super::note_capsules::remove_from_queue(id, cx);
                        }
                    }),
                    Err(error) => {
                        view.closing = false;
                        view.error = Some(error.to_string());
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }
}
