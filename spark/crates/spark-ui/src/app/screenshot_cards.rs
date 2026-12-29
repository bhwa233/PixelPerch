use super::{Mode, WindowHost, edit_screenshot};
use crate::{platform, screenshots};
use gpui_kit::assets::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::collections::HashMap;

#[derive(Default)]
struct Cards(HashMap<String, (AnyWindowHandle, WeakEntity<Card>)>);

impl Global for Cards {}

pub(super) fn install(cx: &mut App) {
    cx.set_global(Cards::default());
}

pub(crate) fn show(
    image: screenshots::Image,
    bounds: Option<screenshots::PinBounds>,
    cx: &mut App,
) -> Result<(), String> {
    if update(&image, cx) {
        return Ok(());
    }
    let id = image.id.clone();
    let (img_w, img_h) = (image.width, image.height);
    let size = size(px(img_w as f32), px(img_h as f32));
    let initial = Bounds::centered(None, size, cx);
    let card_title = crate::i18n::tr_format!("截图 {}", "Screenshot {}", &id[..id.len().min(8)]);
    let key = crate::desktop_cards::CardKind::Screenshot { id: id.clone() }.key();
    let pinned = super::desktop_cards_view::card_topmost(&key, cx);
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
        window_bounds: Some(WindowBounds::Windowed(initial)),
        window_min_size: Some(gpui_kit::size(px(120.), px(90.))),
        ..Default::default()
    };
    let (handle, view) = WindowHost::open(options, Mode::Card, cx, |window, cx| {
        window.set_window_title(&card_title);
        cx.new(|_| Card {
            image,
            error: None,
            bounds_changed: None,
        })
    })?;
    let close_id = id.clone();
    let placement = handle.update(cx, |_, window, cx| {
        window.on_window_should_close(cx, move |_, cx| {
            let close_id = close_id.clone();
            cx.defer(move |cx| {
                let _ = unpin(&close_id, cx);
            });
            false
        });
        platform::set_aspect_ratio_sizing(window, img_w, img_h)?;
        platform::set_taskbar_visible(window, !pinned)?;
        if let Some(bounds) = bounds {
            let recovered = platform::recover_pin_bounds(bounds)?;
            platform::set_pin_bounds(
                window,
                recovered,
                pinned && super::desktop_cards_view::cards_topmost(recovered, cx),
            )?;
        }
        if let Ok(initial_bounds) = platform::pin_bounds(window) {
            super::desktop_cards_view::record_card(
                crate::desktop_cards::CardKind::Screenshot { id: id.clone() },
                crate::i18n::tr_format!("截图 {}", "Screenshot {}", &id[..id.len().min(8)]),
                initial_bounds,
                window,
                cx,
            );
        }
        view.update(cx, |view, cx| {
            view.bounds_changed = Some(cx.observe_window_bounds(window, |view, window, cx| {
                let result = platform::pin_bounds(window)
                    .map_err(Into::into)
                    .and_then(|bounds| {
                        super::desktop_cards_view::record_card(
                            crate::desktop_cards::CardKind::Screenshot {
                                id: view.image.id.clone(),
                            },
                            crate::i18n::tr_format!(
                                "截图 {}",
                                "Screenshot {}",
                                &view.image.id[..view.image.id.len().min(8)]
                            ),
                            bounds,
                            window,
                            cx,
                        );
                        screenshots::save_bounds(
                            &crate::storage::data_directory()?,
                            &view.image.id,
                            bounds,
                        )
                    });
                if let Err(error) = result {
                    view.error = Some(error.to_string());
                    cx.notify();
                }
            }));
        });
        // Run the same layout observer after placement so any recovered bounds are persisted.
        window.bounds_changed(cx);
        super::desktop_cards_view::show_card(window, cx);
        Ok::<_, std::io::Error>(())
    });
    if let Err(error) = placement
        .map_err(|error| error.to_string())
        .and_then(|result| result.map_err(|error| error.to_string()))
    {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
        return Err(error);
    }
    cx.global_mut::<Cards>()
        .0
        .insert(id, (handle, view.downgrade()));
    Ok(())
}

pub(crate) fn update(image: &screenshots::Image, cx: &mut App) -> bool {
    let Some((_, view)) = cx.global::<Cards>().0.get(&image.id).cloned() else {
        return false;
    };
    if view
        .update(cx, |view, cx| {
            view.image = image.clone();
            cx.notify();
        })
        .is_ok()
    {
        true
    } else {
        cx.global_mut::<Cards>().0.remove(&image.id);
        false
    }
}

pub(crate) fn close(id: &str, cx: &mut App) {
    if let Some((handle, _)) = cx.global_mut::<Cards>().0.remove(id) {
        let _ = handle.update(cx, |_, window, _| window.remove_window());
    }
    super::desktop_cards_view::remove_card(
        &crate::desktop_cards::CardKind::Screenshot { id: id.to_owned() }.key(),
        cx,
    );
}

pub(super) fn preview_path(id:&str,cx:&App)->Option<std::path::PathBuf>{
    let (_,view)=cx.try_global::<Cards>()?.0.get(id)?;
    Some(view.upgrade()?.read(cx).image.path.clone())
}

pub(super) fn unpin(id: &str, cx: &mut App) -> crate::storage::Result<()> {
    screenshots::set_pinned(&crate::storage::data_directory()?, id, false)?;
    close(id, cx);
    Ok(())
}

struct Card {
    image: screenshots::Image,
    error: Option<String>,
    bounds_changed: Option<Subscription>,
}

impl Render for Card {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let id = self.image.id.clone();
        div()
            .relative()
            .size_full()
            .child(
                div()
                    .size_full()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        img(self.image.path.clone())
                            .size_full()
                            .object_fit(ObjectFit::Contain),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .right_0()
                    .top_0()
                    .flex()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        Button::new("edit-screenshot-card")
                            .icon(IconName::Pencil)
                            .ghost()
                            .tooltip(crate::i18n::tr("编辑标注", "Edit annotation"))
                            .accessibility_label(crate::i18n::tr("编辑标注", "Edit annotation"))
                            .on_click(move |_, _, cx| edit_screenshot(id.clone(), cx)),
                    )
                    .child(
                        Button::new("unpin-screenshot-card")
                            .icon(IconName::X)
                            .ghost()
                            .tooltip(crate::i18n::tr("取消固定截图", "Unpin screenshot"))
                            .accessibility_label(crate::i18n::tr(
                                "取消固定截图",
                                "Unpin screenshot",
                            ))
                            .on_click(cx.listener(|view, _, _, cx| {
                                let id = view.image.id.clone();
                                let view = cx.weak_entity();
                                cx.defer(move |cx| {
                                    if let Err(error) = unpin(&id, cx) {
                                        let _ = view.update(cx, |view, cx| {
                                            view.error = Some(error.to_string());
                                            cx.notify();
                                        });
                                    }
                                });
                            })),
                    ),
            )
            .when_some(self.error.clone(), |card, error| {
                card.child(div().absolute().bottom_0().child(error))
            })
    }
}
