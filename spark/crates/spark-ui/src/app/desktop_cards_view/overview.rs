//! Desktop overview grid. Runtime state stays in the parent to keep layout persistence independent of filtering.
use super::*;
use crate::app;

#[derive(Clone, Copy, Default, Eq, PartialEq)]
enum Filter {
    #[default]
    All,
    Notes,
    Screenshots,
    Plugins,
    Folded,
}

impl Filter {
    fn matches(self, entry: &CardEntry) -> bool {
        match self {
            Self::All => true,
            Self::Notes => matches!(entry.kind, CardKind::Note { .. }),
            Self::Screenshots => matches!(entry.kind, CardKind::Screenshot { .. }),
            Self::Plugins => matches!(entry.kind, CardKind::Plugin { .. }),
            Self::Folded => entry.folded,
        }
    }
}

struct Tile {
    entry: CardEntry,
    body: String,
    category: String,
    image: Option<std::path::PathBuf>,
    monitor: Option<usize>,
}

fn monitor_number(bounds: PinBounds, screens: &[DisplayId]) -> Option<usize> {
    use windows_sys::Win32::{
        Foundation::RECT,
        Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromRect},
    };
    let rect = RECT {
        left: bounds.x,
        top: bounds.y,
        right: bounds.x.saturating_add(bounds.width),
        bottom: bounds.y.saturating_add(bounds.height),
    };
    let display =
        DisplayId::new(unsafe { MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST) } as u64);
    screens.iter().position(|d| *d == display).map(|n| n + 1)
}

/// A folded note has no HWND. Never store its synthetic tile in the live window map.
fn card_tiles(
    state: &DesktopCardsState,
    notes: Vec<(crate::notes::service::DesktopNote, Option<PinBounds>, bool)>,
    live: &HashMap<String, AnyWindowHandle>,
    screens: &[DisplayId],
) -> Vec<Tile> {
    let mut entries = state.cards.clone();
    let mut details = HashMap::new();
    for (note, bounds, topmost) in notes {
        let kind = CardKind::Note { id: note.id };
        let key = kind.key();
        let folded = !live.contains_key(&key);
        let entry = entries.entry(key).or_insert_with(|| CardEntry {
            kind,
            title: note.title.clone(),
            topmost,
            folded,
            bounds: bounds.unwrap_or(PinBounds {
                x: 0,
                y: 0,
                width: 0,
                height: 0,
            }),
        });
        entry.folded = folded;
        entry.title = note.title.clone();
        details.insert(note.id, note);
    }
    let mut tiles = Vec::new();
    for (_, entry) in entries {
        let note = match &entry.kind {
            CardKind::Note { id } => details.remove(id),
            _ => None,
        }
        .unwrap_or_default();
        let monitor = (entry.bounds.width > 0)
            .then(|| monitor_number(entry.bounds, screens))
            .flatten();
        tiles.push(Tile {
            entry,
            monitor,
            body: note.body,
            category: note.category,
            image: note.cover,
        });
    }
    tiles.sort_by_key(|t| (t.entry.folded, !t.entry.topmost));
    tiles
}

fn reveal(kind: &CardKind, cx: &mut App) {
    if cards_hidden(cx) {
        toggle_cards(cx)
    }
    match kind {
        CardKind::Note { id } => app::note_capsules::open_note(*id, false, true, cx),
        other => {
            let key = other.key();
            if let Some(handle) = cx.global::<CardsRuntime>().windows.get(&key).copied() {
                let _ = handle.update(cx, |_, w, cx| {
                    show_card(w, cx);
                    if let Ok(bounds) = platform::pin_bounds(w) {
                        let _ =
                            platform::host::bring_to_front(w, effective_topmost(&key, bounds, cx));
                    }
                });
            } else if matches!(other, CardKind::Screenshot { .. }) {
                app::open_screenshot_history(cx);
            }
        }
    }
}

pub(super) struct OverviewView {
    state: DesktopCardsState,
    message: Option<String>,
    filter: Filter,
}

impl OverviewView {
    pub(super) fn new(cx: &mut Context<Self>) -> Self {
        Self {
            state: cx.global::<CardsRuntime>().state.clone(),
            message: None,
            filter: Filter::All,
        }
    }
    pub(super) fn refresh(&mut self, cx: &mut Context<Self>) {
        self.state = cx.global::<CardsRuntime>().state.clone();
        cx.notify();
    }

    fn move_here(&mut self, cx: &mut Context<Self>) {
        let Some(mon) = platform::host::cursor_monitor() else {
            self.message = Some(tr("未找到当前屏幕", "No active display").to_owned());
            cx.notify();
            return;
        };
        let mut state = cx.global::<CardsRuntime>().state.clone();
        state.move_group_to_work_area(mon.work);
        let placements: Vec<_> = cx
            .global::<CardsRuntime>()
            .windows
            .iter()
            .filter_map(|(key, handle)| Some((*handle, state.cards.get(key)?.clone())))
            .collect();
        let result = placements.into_iter().try_for_each(|(handle, entry)| {
            handle
                .update(cx, |_, window, cx| {
                    platform::set_pin_bounds(
                        window,
                        entry.bounds,
                        entry.topmost && cards_topmost(entry.bounds, cx),
                    )?;
                    window.bounds_changed(cx);
                    Ok::<_, std::io::Error>(())
                })
                .map_err(|e| e.to_string())?
                .map_err(|e| e.to_string())
        });
        self.message = Some(match result {
            Ok(()) => tr("已移至当前屏幕", "Moved to this display").to_owned(),
            Err(error) => error,
        });
        self.refresh(cx);
    }

    fn tile(&self, tile: &Tile, cx: &mut Context<Self>) -> Div {
        let g = app::perch::glass(cx);
        let entry = &tile.entry;
        let kind = entry.kind.clone();
        let key = kind.key();
        let icon = match &kind {
            CardKind::Note { .. } => IconName::StickyNote,
            CardKind::Screenshot { .. } => IconName::Image,
            CardKind::Plugin { .. } => IconName::Puzzle,
        };
        let color = if tile.category.is_empty() {
            g.accent
        } else {
            app::perch::category_color(&tile.category, cx)
        };
        let monitor = tile
            .monitor
            .map(|n| crate::i18n::tr_format!("显示器 {n}", "Display {n}"))
            .unwrap_or_default();
        let status = if entry.folded {
            Some(tr("已折叠", "Folded"))
        } else if entry.topmost {
            Some(tr("已置顶", "On top"))
        } else {
            None
        };
        let image = match &kind {
            CardKind::Screenshot { id } => app::screenshot_cards::preview_path(id, cx),
            _ => tile.image.clone(),
        };
        let caption = match &kind {
            CardKind::Note { .. } => tile.category.clone(),
            CardKind::Screenshot { .. } => {
                format!("{} × {}", entry.bounds.width, entry.bounds.height)
            }
            CardKind::Plugin { plugin_id, .. } => plugin_id.clone(),
        };
        let target = kind.clone();
        let open = kind.clone();
        let remove = kind.clone();
        let folded = entry.folded;
        let pinned = entry.topmost;
        let manager = cx.weak_entity();
        let menu = Button::new(SharedString::from(format!("tile-menu-{key}")))
            .icon(IconName::Ellipsis)
            .ghost()
            .xsmall()
            .accessibility_label(tr("卡片操作", "Card actions"))
            .dropdown_menu(move |menu, _, _| {
                let open = open.clone();
                let mut menu = menu.item(
                    PopupMenuItem::new(tr("打开", "Open"))
                        .on_click(move |_, _, cx| reveal(&open, cx)),
                );
                if let CardKind::Note { id } = &target {
                    let id = *id;
                    menu = menu.item(
                        PopupMenuItem::new(tr("在便签管理器中编辑", "Edit in notes")).on_click(
                            move |_, _, cx| cx.defer(move |cx| app::open_note_manager(id, cx)),
                        ),
                    );
                    if !folded {
                        menu = menu.item(
                            PopupMenuItem::new(tr("收起为胶囊", "Fold into capsule"))
                                .on_click(move |_, _, cx| app::note_cards::fold(id, cx)),
                        );
                    }
                }
                let pin = target.clone();
                menu = menu.item(
                    PopupMenuItem::new(if pinned {
                        tr("取消置顶", "Disable always on top")
                    } else {
                        tr("窗口置顶", "Always on top")
                    })
                    .on_click(move |_, _, cx| {
                        if let CardKind::Note { id } = &pin {
                            app::note_cards::set_topmost(*id, !pinned, cx)
                        } else {
                            set_card_topmost(&pin.key(), !pinned, cx)
                        }
                        refresh_overview(cx);
                    }),
                );
                let remove = remove.clone();
                let manager = manager.clone();
                menu.separator().item(
                    PopupMenuItem::new(tr("从桌面移除", "Remove from desktop")).on_click(
                        move |_, _, cx| {
                            if let Err(e) = unpin(&remove, cx) {
                                let _ = manager.update(cx, |v, cx| {
                                    v.message = Some(e);
                                    cx.notify();
                                });
                            }
                        },
                    ),
                )
            });
        div()
            .h(px(154.))
            .flex_1()
            .min_w_0()
            .rounded(px(14.))
            .bg(g.panel)
            .border_1()
            .border_color(g.line)
            .px(px(12.))
            .py(px(10.))
            .gap_1()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(Icon::new(icon).size(px(15.)).text_color(color))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_size(px(14.))
                            .child(entry.title.clone()),
                    )
                    .when_some(status, |d, s| {
                        d.child(
                            div()
                                .px_1()
                                .rounded(px(6.))
                                .bg(g.chip)
                                .text_size(px(12.))
                                .text_color(if folded { g.muted } else { g.accent })
                                .child(s),
                        )
                    })
                    .child(menu),
            )
            .child(
                div()
                    .id(SharedString::from(key))
                    .role(Role::Button)
                    .aria_label(format!("{} · {}", entry.kind.kind_label(), entry.title))
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .overflow_hidden()
                    .cursor_pointer()
                    .rounded(px(7.))
                    .hover(|d| d.bg(g.hover))
                    .children(
                        tile.body
                            .lines()
                            .filter(|l| !l.trim().is_empty())
                            .take(if image.is_some() { 1 } else { 3 })
                            .map(|s| {
                                div()
                                    .truncate()
                                    .text_size(px(14.))
                                    .text_color(g.muted)
                                    .child(s.to_owned())
                            }),
                    )
                    .when_some(image, |d, path| {
                        d.child(
                            img(path)
                                .w_full()
                                .rounded(px(9.))
                                .flex_1()
                                .min_h_0()
                                .object_fit(ObjectFit::Cover),
                        )
                    })
                    .on_click(move |_, _, cx| reveal(&kind, cx)),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(g.line)
                    .pt_1()
                    .flex()
                    .items_center()
                    .gap_2()
                    .justify_between()
                    .text_color(g.muted)
                    .text_size(px(12.))
                    .child(monitor)
                    .child(div().min_w_0().truncate().child(caption)),
            )
    }
}

impl Render for OverviewView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let g = app::perch::glass(cx);
        let width = f32::from(window.viewport_size().width);
        let cols = if width >= 870. {
            3
        } else if width >= 595. {
            2
        } else {
            1
        };
        let runtime = cx.global::<CardsRuntime>();
        let hidden = runtime.hidden;
        let active = !runtime.windows.is_empty();
        let screens: Vec<_> = cx.displays().iter().map(|d| d.id()).collect();
        let tiles = card_tiles(
            &self.state,
            app::note_capsules::previews(cx),
            &runtime.windows,
            &screens,
        );
        let can_fold = tiles
            .iter()
            .any(|t| matches!(t.entry.kind, CardKind::Note { .. }) && !t.entry.folded);
        let spacious = width >= 710.;
        let inset = px(if spacious { 24. } else { 14. });
        let mut tabs = div()
            .flex()
            .gap_2()
            .flex_wrap()
            .px(inset)
            .pb(px(8.))
            .flex_shrink_0();
        for (i, (filter, name)) in [
            (Filter::All, tr("全部", "All")),
            (Filter::Notes, tr("便签", "Notes")),
            (Filter::Screenshots, tr("截图", "Screenshots")),
            (Filter::Plugins, tr("插件", "Plugins")),
            (Filter::Folded, tr("已折叠", "Folded")),
        ]
        .into_iter()
        .enumerate()
        {
            let selected = filter == self.filter;
            let count = tiles.iter().filter(|t| filter.matches(&t.entry)).count();
            tabs = tabs.child(
                div()
                    .id(("card-filter", i))
                    .role(Role::Button)
                    .aria_label(name)
                    .rounded_full()
                    .h(px(30.))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_1()
                    .bg(if selected {
                        g.accent.opacity(0.14)
                    } else {
                        g.chip
                    })
                    .border_1()
                    .border_color(if selected {
                        g.accent.opacity(0.52)
                    } else {
                        g.line
                    })
                    .text_size(px(14.))
                    .cursor_pointer()
                    .hover(|d| d.bg(g.selected))
                    .child(name)
                    .child(
                        div()
                            .text_color(if selected { g.accent } else { g.muted })
                            .text_size(px(12.))
                            .child(count.to_string()),
                    )
                    .on_click(cx.listener(move |v, _, _, cx| {
                        v.filter = filter;
                        v.message = None;
                        cx.notify()
                    })),
            );
        }
        let mut grid = div()
            .id(("cards-list", self.filter as usize))
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.))
            .px(inset)
            .pt(px(if spacious { 30. } else { 14. }))
            .pb(px(16.))
            .border_t_1()
            .border_color(g.line);
        let visible = tiles
            .iter()
            .filter(|tile| self.filter.matches(&tile.entry))
            .collect::<Vec<_>>();
        for row in visible.chunks(cols) {
            grid = grid.child(
                div()
                    .flex()
                    .flex_shrink_0()
                    .gap(px(12.))
                    .w_full()
                    .children(row.iter().map(|item| self.tile(item, cx)))
                    .children((row.len()..cols).map(|_| div().flex_1().min_w_0())),
            );
        }
        if visible.is_empty() {
            grid = grid.child(
                div()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap_3()
                    .text_color(g.muted)
                    .child(Icon::new(IconName::LayoutGrid).size(px(30.)))
                    .child(if tiles.is_empty() {
                        tr("暂无固定的桌面卡片", "No desktop cards pinned")
                    } else {
                        tr("此分类中暂无卡片", "No cards in this category")
                    }),
            );
        }
        let summary = (1..=screens.len())
            .filter_map(|n| {
                let count = tiles.iter().filter(|t| t.monitor == Some(n)).count();
                (count > 0).then(|| {
                    crate::i18n::tr_format!("显示器 {n} · {count} 张", "Display {n} · {count}")
                })
            })
            .collect::<Vec<_>>()
            .join("     ");
        let header = app::chrome::secondary_header(
            IconName::LayoutGrid,
            tr("桌面卡片总览", "Desktop cards"),
            cx,
        )
        .h(px(46.))
        .border_color(g.line)
        .child(app::chrome::window_caption_controls(
            "cards-overview-win",
            window,
            true,
        ))
        .child(
            Button::new("cards-overview-close")
                .small()
                .icon(IconName::X)
                .ghost()
                .accessibility_label(tr("关闭桌面卡片总览", "Close overview"))
                .on_click(|_, w, cx| WindowHost::hide(w, cx, true)),
        );
        let more = Button::new("cards-toggle-capsules")
            .ghost()
            .bg(g.chip)
            .icon(IconName::Ellipsis)
            .accessibility_label(tr("更多操作", "More actions"))
            .dropdown_menu(|menu, _, _| {
                let capsules = PopupMenuItem::new(tr("显示或隐藏胶囊栏", "Toggle capsules"))
                    .on_click(|_, _, cx| cx.defer(app::note_capsules::toggle_bar));
                let library =
                    PopupMenuItem::new(tr("打开便签管理", "Open notes")).on_click(|_, _, cx| {
                        cx.defer(|cx| {
                            app::run_builtin_action(
                                crate::launcher::commands::PaneBuiltinAction::OpenNotes,
                                cx,
                            )
                        })
                    });
                menu.item(capsules).item(library)
            });
        let action = |key: &'static str| {
            Button::new(key)
                .ghost()
                .bg(g.chip)
                .when(!spacious, |b| b.small())
                .h(px(30.))
                .rounded(px(9.))
        };
        let toolbar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .flex_shrink_0()
            .gap(px(8.))
            .px(inset)
            .py(px(8.))
            .child(
                action("cards-new")
                    .icon(IconName::Plus)
                    .label(tr("新建便签", "New note"))
                    .on_click(|_, _, cx| {
                        cx.defer(|cx| app::note_capsules::create_card(String::new(), cx))
                    }),
            )
            .child(
                action("cards-toggle-visibility")
                    .icon(if hidden {
                        IconName::Eye
                    } else {
                        IconName::EyeOff
                    })
                    .label(if hidden {
                        tr("显示全部", "Show all")
                    } else {
                        tr("隐藏全部", "Hide all")
                    })
                    .disabled(!active && !hidden)
                    .on_click(|_, _, cx| toggle_cards(cx)),
            )
            .child(
                action("cards-fold")
                    .icon(IconName::ChevronsRight)
                    .label(tr("收起便签", "Fold notes"))
                    .disabled(!can_fold)
                    .on_click(|_, _, cx| {
                        cx.defer(|cx| app::note_cards::collect(None, usize::MAX, cx))
                    }),
            )
            .child(
                action("cards-move-here")
                    .icon(IconName::Monitor)
                    .label(tr("移至当前屏幕", "Move to this display"))
                    .disabled(!active)
                    .on_click(cx.listener(|v, _, _, cx| v.move_here(cx))),
            )
            .child(div().flex_1())
            .child(more);
        let fullscreen = tr("全屏时自动隐藏", "Hide during fullscreen");
        let hide_switch = Switch::new("cards-yield-fs")
            .checked(self.state.yield_fullscreen)
            .accessibility_label(fullscreen)
            .on_click(|checked: &bool, _, cx| {
                cx.global_mut::<CardsRuntime>().state.yield_fullscreen = *checked;
                save_layout(cx);
                app::note_cards::sync_visibility(false, cx);
                app::note_capsules::apply_topmost(cx);
            });
        let footer = div()
            .h(px(42.))
            .px(inset)
            .border_t_1()
            .border_color(g.line)
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap_2()
            .text_size(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_color(g.muted)
                    .child(self.message.clone().unwrap_or(summary)),
            )
            .when(self.message.is_some(), |d| {
                d.child(
                    Button::new("clear-card-status")
                        .ghost()
                        .xsmall()
                        .icon(IconName::X)
                        .accessibility_label(tr("关闭提示", "Dismiss"))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.message = None;
                            cx.notify()
                        })),
                )
            })
            .child(fullscreen)
            .child(hide_switch);
        div()
            .size_full()
            .rounded(px(20.))
            .overflow_hidden()
            .text_color(g.ink)
            .flex()
            .flex_col()
            .child(header)
            .child(toolbar)
            .child(tabs)
            .child(grid)
            .child(footer)
    }
}

#[cfg(test)]
mod overview_tests {
    use super::*;
    use crate::notes::service::DesktopNote;
    use core::prelude::v1::test;
    #[test]
    fn folded_cards_are_deduplicated_and_do_not_pollute_saved_layout() {
        let mut state = DesktopCardsState::default();
        let bounds = PinBounds {
            x: 0,
            y: 0,
            width: 0,
            height: 0,
        };
        state.upsert(CardEntry {
            kind: CardKind::Note { id: 3 },
            title: "outdated".into(),
            topmost: true,
            folded: false,
            bounds,
        });
        let notes = [3, 7]
            .map(|id| {
                (
                    DesktopNote {
                        id,
                        title: format!("Note {id}"),
                        ..Default::default()
                    },
                    None,
                    true,
                )
            })
            .to_vec();
        let cards = card_tiles(&state, notes, &HashMap::new(), &[]);
        assert_eq!(cards.len(), 2);
        assert!(
            cards
                .iter()
                .all(|t| Filter::Folded.matches(&t.entry) && Filter::Notes.matches(&t.entry))
        );
        assert_eq!(cards[0].entry.title, "Note 3");
        assert_eq!(state.cards.len(), 1);
        assert!(!state.cards.values().next().unwrap().folded);
    }
}
