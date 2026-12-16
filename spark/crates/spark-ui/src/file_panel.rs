use crate::{app, files, platform};
use gpui_kit::assets::IconName;
use gpui_kit::base::actions::Confirm;
use gpui_kit::base::{Disableable, Selectable};
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::empty::{Empty, EmptyDescription, EmptyHeader};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::list::{List, ListDelegate, ListItem, ListState};
use gpui_kit::component::menu::DropdownMenu;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme, Icon, IndexPath, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;

// Pane's file results use a 50 DIP row, including for page navigation.
const ROW_HEIGHT: f32 = 50.;

actions!(pane, [DialogShiftEnter]);

#[derive(Action, Clone, PartialEq, Eq)]
#[action(namespace = pane, no_json)]
struct SetFileCategory(files::Category);

#[derive(Default)]
struct Results {
    query: String,
    category: files::Category,
    modified: bool,
    offset: i32,
    total: i32,
    entries: Vec<files::Hit>,
    error: Option<String>,
    selected: Option<IndexPath>,
}

impl ListDelegate for Results {
    type Item = ListItem;

    fn items_count(&self, _: usize, _: &App) -> usize {
        self.entries.len()
    }

    fn render_item(
        &mut self,
        index: IndexPath,
        _: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Option<ListItem> {
        let hit = self.entries.get(index.row)?;
        let name = hit.name.to_string_lossy().into_owned();
        let parent = hit
            .path
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();
        let modified = hit.modified.map(|date| {
            date.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        });
        let size = hit.bytes.map(format_bytes);
        let type_badge = if hit.folder {
            Some("DIR".to_owned())
        } else {
            hit.path
                .extension()
                .and_then(|ext| ext.to_str())
                .map(|ext| ext.to_ascii_uppercase())
        };
        let list = cx.weak_entity();
        let icon = if hit.folder {
            IconName::FolderOpen
        } else {
            IconName::FileText
        };
        let muted = cx.theme().muted_foreground;
        let stroke = cx.theme().border;
        let control = cx.theme().secondary;
        Some(
            ListItem::new(("file-hit", index.row))
                .h(px(ROW_HEIGHT))
                .rounded(cx.theme().radius_lg)
                .role(Role::Group)
                .accessibility_label(name.clone())
                .on_drag(hit.path.clone(), move |file, _, window, cx| {
                    let file = file.clone();
                    let list = list.clone();
                    let handle = window.window_handle();
                    cx.spawn(async move |cx| {
                        let Ok(owner) = cx.update(|cx| {
                            handle.update(cx, |_, window, cx| {
                                cx.stop_active_drag(window);
                                platform::hwnd(window) as usize
                            })
                        }) else {
                            return;
                        };
                        // Shell pumps window messages during the drag. Release the App borrow first.
                        if let Err(error) = platform::drag_file(owner, &file) {
                            let _ = list.update(cx, |list, cx| {
                                list.delegate_mut().error = Some(error.to_string());
                                cx.notify();
                            });
                        }
                    })
                    .detach();
                    cx.new(|_| gpui_kit::Empty)
                })
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .gap_3()
                        .child(
                            div()
                                .size(px(32.))
                                .flex_shrink_0()
                                .rounded(px(8.))
                                .bg(control)
                                .border_1()
                                .border_color(stroke)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(Icon::new(icon).size(px(16.)).text_color(muted)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(1.))
                                .child(div().truncate().text_size(px(14.)).child(name))
                                .when(!parent.is_empty(), |col| {
                                    col.child(
                                        div()
                                            .truncate()
                                            .text_size(px(11.))
                                            .text_color(muted)
                                            .child(parent),
                                    )
                                }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .items_end()
                                        .text_size(px(11.))
                                        .line_height(px(15.))
                                        .text_color(muted)
                                        .when_some(modified, |col, m| col.child(m))
                                        .when_some(size, |col, s| col.child(s)),
                                )
                                .when_some(type_badge, |row_el, badge| {
                                    row_el.child(
                                        Tag::secondary().outline().rounded_full().child(badge),
                                    )
                                }),
                        ),
                ),
        )
    }

    fn render_empty(
        &mut self,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) -> impl IntoElement {
        let status = if self.query.is_empty() {
            crate::i18n::tr("搜索文件", "Search files")
        } else {
            crate::i18n::tr("未找到文件", "No files found")
        };
        div()
            .id("file-search-empty")
            .when(self.error.is_none(), |pane| {
                pane.role(Role::Status).aria_label(status).child(
                    Empty::new().header(
                        EmptyHeader::new().description(EmptyDescription::new().child(status)),
                    ),
                )
            })
    }

    fn perform_search(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) -> Task<()> {
        if self.query != query {
            self.query = query.to_owned();
            self.offset = 0;
        }
        self.error = None;
        self.entries.clear();
        self.total = 0;
        cx.notify();
        if query.is_empty() {
            return Task::ready(());
        }
        let (search, cancel) = match files::Search::new() {
            Ok(handles) => handles,
            Err(error) => {
                self.error = Some(error.to_string());
                return Task::ready(());
            }
        };
        let query = query.to_owned();
        let (category, modified, offset) = (self.category, self.modified, self.offset);
        let job =
            cx.background_spawn(async move { search.page(&query, category, modified, offset) });
        cx.spawn_in(window, async move |list, cx| {
            let _cancel = cancel;
            let result = job.await;
            let _ = cx.update(|window, cx| {
                let _ = list.update(cx, |list, cx| {
                    let delegate = list.delegate_mut();
                    match result {
                        Ok(page) => {
                            delegate.total = page.total;
                            delegate.entries = page.hits;
                        }
                        Err(error) => delegate.error = Some(error.to_string()),
                    }
                    let first = (!delegate.entries.is_empty()).then_some(IndexPath::default());
                    list.set_selected_index(first, window, cx);
                    cx.notify();
                });
            });
        })
    }

    fn set_selected_index(
        &mut self,
        index: Option<IndexPath>,
        _: &mut Window,
        _: &mut Context<ListState<Self>>,
    ) {
        self.selected = index;
    }

    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        self.activate(secondary, false, window, cx);
    }

    fn cancel(&mut self, window: &mut Window, cx: &mut Context<ListState<Self>>) {
        self.dismiss(window, cx);
    }
}

impl Results {
    fn dismiss(&self, window: &Window, cx: &mut App) {
        app::dismiss(window, cx, true);
    }

    fn activate(
        &mut self,
        secondary: bool,
        _shift: bool,
        window: &mut Window,
        cx: &mut Context<ListState<Self>>,
    ) {
        if let Some(hit) = self.selected.and_then(|index| self.entries.get(index.row)) {
            let result = if secondary {
                platform::host::reveal_in_explorer(&hit.path)
            } else {
                platform::open(window, &hit.path)
            };
            match result {
                Ok(()) => app::dismiss(window, cx, false),
                Err(error) => {
                    self.error = Some(error.to_string());
                    cx.notify();
                }
            }
        }
    }
}

pub struct FilePanel {
    list: Entity<ListState<Results>>,
    category_focus: FocusHandle,
    show_preview: bool,
    _subscription: Subscription,
    _keys: Subscription,
}

impl FilePanel {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let list = cx.new(|cx| ListState::new(Results::default(), window, cx).searchable(true));
        let subscription = cx.observe(&list, |_, _, cx| cx.notify());
        let window_id = window.window_handle().window_id();
        let view = cx.weak_entity();
        let keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() == window_id
                && !event
                    .context_stack
                    .iter()
                    .any(|context| context.contains("PopupMenu"))
                && view
                    .update(cx, |view, cx| view.handle_key(&event.keystroke, window, cx))
                    .is_ok_and(|handled| handled)
            {
                window.prevent_default();
                cx.stop_propagation();
            }
        });
        Self {
            list,
            category_focus: cx.focus_handle(),
            show_preview: true,
            _subscription: subscription,
            _keys: keys,
        }
    }

    pub fn search(
        &mut self,
        query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.list.update(cx, |list, cx| {
            list.delegate_mut().offset = 0;
            list.set_query(query, window, cx);
            list.focus(window, cx);
        });
    }

    fn handle_key(&mut self, key: &Keystroke, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if key.modifiers.alt || key.modifiers.platform {
            return false;
        }
        match (key.key.as_str(), key.modifiers.control) {
            ("escape", false) => self.list.update(cx, |list, cx| {
                if list.delegate().query.is_empty() {
                    list.delegate().dismiss(window, cx);
                } else {
                    list.set_query("", window, cx);
                    list.focus(window, cx);
                }
            }),
            ("w", true) => self
                .list
                .update(cx, |list, cx| list.delegate().dismiss(window, cx)),
            ("tab", false) => self.list.update(cx, |list, cx| {
                let state = list.delegate_mut();
                let categories = files::Category::OPTIONS;
                let index = categories
                    .iter()
                    .position(|c| *c == state.category)
                    .unwrap_or(0);
                let step = if key.modifiers.shift {
                    categories.len() - 1
                } else {
                    1
                };
                state.category = categories[(index + step) % categories.len()];
                state.offset = 0;
                let query = state.query.clone();
                list.set_query(&query, window, cx);
            }),
            ("up" | "down" | "pageup" | "pagedown", false) => self.list.update(cx, |list, cx| {
                let count = list.delegate().entries.len();
                if count > 0 {
                    let page = (f32::from(list.scroll_handle().base_handle().bounds().size.height)
                        / ROW_HEIGHT) as usize;
                    let index = list.selected_index().map_or(0, |ix| ix.row);
                    let next = match key.key.as_str() {
                        "up" => index.saturating_sub(1),
                        "down" => (index + 1).min(count - 1),
                        "pageup" => index.saturating_sub(page),
                        _ => (index + page).min(count - 1),
                    };
                    let next = IndexPath::new(next);
                    list.set_selected_index(Some(next), window, cx);
                    list.scroll_to_item(next, ScrollStrategy::Nearest, window, cx);
                }
            }),
            _ => return false,
        }
        cx.notify();
        true
    }
}

impl Render for FilePanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let results = self.list.read(cx).delegate();
        let active = results
            .selected
            .and_then(|index| results.entries.get(index.row))
            .cloned();
        let category = results.category;
        let offset = results.offset;
        let total = results.total;
        let sort_order = if results.modified {
            crate::i18n::tr("修改时间", "Modified")
        } else {
            crate::i18n::tr("名称", "Name")
        };
        let folders_only = false;
        let dialog_app: Option<String> = None;
        let is_dialog = false;
        let list = self.list.downgrade();
        let category_focus = self.category_focus.clone();
        let change_sort = list.clone();
        let error = results.error.clone();
        let stroke = cx.theme().border;
        let muted = cx.theme().muted_foreground;
        let sidebar_bg = cx.theme().sidebar;
        let card_bg = cx.theme().group_box;
        div()
            .size_full()
            .bg(cx.theme().background)
            .flex()
            .flex_col()
            .on_action(cx.listener(|view, action: &SetFileCategory, window, cx| {
                view.list.update(cx, |list, cx| {
                    let selected = list.delegate_mut();
                    selected.category = action.0;
                    selected.offset = 0;
                    let query = selected.query.clone();
                    list.set_query(&query, window, cx);
                });
            }))
            .when(is_dialog, |panel| {
                panel.key_context("PaneDialogFiles").on_action(cx.listener(
                    |view, _: &DialogShiftEnter, window, cx| {
                        view.list.update(cx, |list, cx| {
                            let index = list.selected_index();
                            let results = list.delegate_mut();
                            results.selected = index;
                            results.activate(false, true, window, cx);
                        });
                    },
                ))
            })
            .child(
                app::chrome::secondary_header(
                    IconName::Search,
                    if is_dialog {
                        crate::i18n::tr("选择文件", "Choose a file")
                    } else {
                        crate::i18n::tr("文件", "Files")
                    },
                    cx,
                )
                .when_some(dialog_app, |header, app_name| {
                    header.child(Tag::primary().rounded_full().child(app_name))
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .child(
                            Button::new("file-filter")
                                .label(category.name())
                                .disabled(folders_only)
                                .ghost()
                                .track_focus(&self.category_focus)
                                .accessibility_label(crate::i18n::tr_format!(
                                    "文件类别：{}",
                                    "File category: {}",
                                    category.name()
                                ))
                                .on_click(move |event, window, cx| {
                                    // The popover already toggles on pointer press.
                                    if matches!(event, ClickEvent::Keyboard(_)) {
                                        category_focus.focus(window, cx);
                                        category_focus.dispatch_action(
                                            &Confirm { secondary: false },
                                            window,
                                            cx,
                                        );
                                    }
                                })
                                .dropdown_menu(move |menu, _, _| {
                                    files::Category::OPTIONS.into_iter().fold(
                                        menu,
                                        |menu, option| {
                                            menu.menu_with_check(
                                                option.name(),
                                                option == category,
                                                Box::new(SetFileCategory(option)),
                                            )
                                        },
                                    )
                                }),
                        )
                        .child(
                            Button::new("file-sort")
                                .label(sort_order)
                                .ghost()
                                .tooltip(crate::i18n::tr("切换排序", "Switch sort order"))
                                .accessibility_label(crate::i18n::tr_format!(
                                    "排序方式：{sort_order}",
                                    "Sort order: {sort_order}"
                                ))
                                .on_click(move |_, window, cx| {
                                    let _ = change_sort.update(cx, |list, cx| {
                                        let selected = list.delegate_mut();
                                        selected.modified = !selected.modified;
                                        selected.offset = 0;
                                        let query = selected.query.clone();
                                        list.set_query(&query, window, cx);
                                    });
                                }),
                        )
                        .child(app::chrome::window_caption_controls(
                            "files-win",
                            window,
                            false,
                        ))
                        .child(
                            Button::new("close-files")
                                .icon(IconName::X)
                                .ghost()
                                .tooltip(crate::i18n::tr("关闭", "Close"))
                                .accessibility_label(crate::i18n::tr("关闭", "Close"))
                                .on_click(cx.listener(|view, _, window, cx| {
                                    view.list.update(cx, |list, cx| {
                                        list.delegate().dismiss(window, cx);
                                    });
                                })),
                        ),
                ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .w(px(144.))
                            .flex_shrink_0()
                            .bg(sidebar_bg)
                            .border_r_1()
                            .border_color(stroke)
                            .p_2()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(files::Category::OPTIONS.into_iter().enumerate().map(
                                |(idx, option)| {
                                    let rail_list = list.clone();
                                    let is_selected = option == category;
                                    Button::new(("file-rail", idx))
                                        .when(is_selected, |b| b.primary())
                                        .when(!is_selected, |b| b.ghost())
                                        .small()
                                        .selected(is_selected)
                                        .disabled(folders_only && !is_selected)
                                        .child(
                                            div()
                                                .w_full()
                                                .flex()
                                                .items_center()
                                                .child(option.name()),
                                        )
                                        .on_click(move |_, window, cx| {
                                            let _ = rail_list.update(cx, |list, cx| {
                                                let selected = list.delegate_mut();
                                                selected.category = option;
                                                selected.offset = 0;
                                                let query = selected.query.clone();
                                                list.set_query(&query, window, cx);
                                            });
                                        })
                                },
                            )),
                    )
                    .child(
                        div().flex_1().min_w_0().min_h_0().p_2().child(
                            List::new(&self.list)
                                .search_placeholder(crate::i18n::tr("搜索文件", "Search files")),
                        ),
                    )
                    .when(self.show_preview, |main| {
                        main.when_some(active, |main, hit| {
                            let path = hit.path.clone();
                            let open_path = path.clone();
                            let reveal_path = path.clone();
                            let copy_path = path.to_string_lossy().into_owned();
                            let is_image = path.extension().is_some_and(|ext| {
                                ["png", "jpg", "jpeg", "bmp", "gif", "webp", "tiff"]
                                    .iter()
                                    .any(|format| ext.eq_ignore_ascii_case(format))
                            });
                            main.child(
                                div()
                                    .id("file-search-preview")
                                    .role(Role::Group)
                                    .aria_label(crate::i18n::tr_format!(
                                        "所选路径：{}",
                                        "Selected path: {}",
                                        path.display()
                                    ))
                                    .w(px(268.))
                                    .flex_shrink_0()
                                    .bg(sidebar_bg)
                                    .border_l_1()
                                    .border_color(stroke)
                                    .p_4()
                                    .flex()
                                    .flex_col()
                                    .gap_3()
                                    .child(
                                        div()
                                            .h(px(150.))
                                            .w_full()
                                            .rounded(px(6.))
                                            .bg(card_bg)
                                            .border_1()
                                            .border_color(stroke)
                                            .overflow_hidden()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(if is_image {
                                                img(path.clone())
                                                    .size_full()
                                                    .object_fit(ObjectFit::Contain)
                                                    .into_any_element()
                                            } else {
                                                Icon::new(if hit.folder {
                                                    IconName::FolderOpen
                                                } else {
                                                    IconName::FileText
                                                })
                                                .size(px(48.))
                                                .text_color(muted)
                                                .into_any_element()
                                            }),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(14.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .truncate()
                                            .child(hit.name.to_string_lossy().into_owned()),
                                    )
                                    .child(
                                        div().flex_1().min_h_0().flex().flex_col().gap_2().child(
                                            div()
                                                .rounded(px(6.))
                                                .border_1()
                                                .border_color(stroke)
                                                .bg(card_bg)
                                                .flex()
                                                .flex_col()
                                                .text_xs()
                                                .when_some(hit.bytes, |preview, bytes| {
                                                    preview.child(
                                                        div()
                                                            .px_3()
                                                            .py_2()
                                                            .border_b_1()
                                                            .border_color(stroke)
                                                            .flex()
                                                            .items_center()
                                                            .justify_between()
                                                            .child(div().text_color(muted).child(
                                                                crate::i18n::tr("大小", "Size"),
                                                            ))
                                                            .child(
                                                                div()
                                                                    .font_family(
                                                                        cx.theme()
                                                                            .mono_font_family
                                                                            .clone(),
                                                                    )
                                                                    .child(format_bytes(bytes)),
                                                            ),
                                                    )
                                                })
                                                .when_some(hit.modified, |preview, date| {
                                                    preview.child(
                                                        div()
                                                            .px_3()
                                                            .py_2()
                                                            .border_b_1()
                                                            .border_color(stroke)
                                                            .flex()
                                                            .items_center()
                                                            .justify_between()
                                                            .child(div().text_color(muted).child(
                                                                crate::i18n::tr(
                                                                    "修改时间",
                                                                    "Modified",
                                                                ),
                                                            ))
                                                            .child(
                                                                div()
                                                                    .font_family(
                                                                        cx.theme()
                                                                            .mono_font_family
                                                                            .clone(),
                                                                    )
                                                                    .child(
                                                                        date.with_timezone(
                                                                            &chrono::Local,
                                                                        )
                                                                        .format("%Y-%m-%d %H:%M")
                                                                        .to_string(),
                                                                    ),
                                                            ),
                                                    )
                                                })
                                                .child(
                                                    div()
                                                        .px_3()
                                                        .py_2()
                                                        .flex()
                                                        .flex_col()
                                                        .gap_1()
                                                        .child(div().text_color(muted).child(
                                                            crate::i18n::tr(
                                                                "完整路径",
                                                                "Full path",
                                                            ),
                                                        ))
                                                        .child(
                                                            div()
                                                                .font_family(
                                                                    cx.theme()
                                                                        .mono_font_family
                                                                        .clone(),
                                                                )
                                                                .text_color(muted)
                                                                .truncate()
                                                                .child(
                                                                    path.to_string_lossy()
                                                                        .into_owned(),
                                                                ),
                                                        ),
                                                ),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .gap_1()
                                            .child(
                                                Button::new("file-preview-open")
                                                    .primary()
                                                    .small()
                                                    .label(crate::i18n::tr("打开", "Open"))
                                                    .on_click(move |_, _, _| {
                                                        let _ = platform::host::open_target(
                                                            &open_path.to_string_lossy(),
                                                            None,
                                                            false,
                                                        );
                                                    }),
                                            )
                                            .child(
                                                Button::new("file-preview-reveal")
                                                    .ghost()
                                                    .small()
                                                    .label(crate::i18n::tr("文件夹", "Folder"))
                                                    .on_click(move |_, _, _| {
                                                        let _ = platform::host::reveal_in_explorer(
                                                            &reveal_path,
                                                        );
                                                    }),
                                            )
                                            .child(
                                                Button::new("file-preview-copy")
                                                    .ghost()
                                                    .small()
                                                    .label(crate::i18n::tr("复制路径", "Copy path"))
                                                    .on_click(move |_, window, _| {
                                                        let _ = platform::clipboard::write_text(
                                                            window,
                                                            copy_path.clone(),
                                                        );
                                                    }),
                                            ),
                                    ),
                            )
                        })
                    }),
            )
            .when_some(error, |panel, error| {
                panel.child(
                    div()
                        .id("file-search-error")
                        .role(Role::Status)
                        .aria_label(error.clone())
                        .px_3()
                        .pb_2()
                        .child(Alert::error("file-search-error-alert", error)),
                )
            })
            .child(
                app::chrome::secondary_footer(cx)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                Switch::new("file-preview-toggle")
                                    .checked(self.show_preview)
                                    .label(crate::i18n::tr("预览", "Preview"))
                                    .on_click(cx.listener(|view, checked: &bool, _, cx| {
                                        view.show_preview = *checked;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(Kbd::label("Enter"))
                                    .child(crate::i18n::tr("打开", "Open")),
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
                            .flex()
                            .items_center()
                            .gap_2()
                            .when(total > files::PAGE_SIZE, |bar| {
                                bar.children(
                                    [
                                        (
                                            -files::PAGE_SIZE,
                                            crate::i18n::tr("上一页", "Previous"),
                                            offset == 0,
                                        ),
                                        (
                                            files::PAGE_SIZE,
                                            crate::i18n::tr("下一页", "Next"),
                                            offset + files::PAGE_SIZE >= total,
                                        ),
                                    ]
                                    .into_iter()
                                    .map(
                                        |(delta, label, disabled)| {
                                            let list = list.clone();
                                            Button::new(label)
                                                .label(label)
                                                .ghost()
                                                .xsmall()
                                                .disabled(disabled)
                                                .on_click(move |_, window, cx| {
                                                    let _ = list.update(cx, |list, cx| {
                                                        let selected = list.delegate_mut();
                                                        selected.offset += delta;
                                                        let query = selected.query.clone();
                                                        list.set_query(&query, window, cx);
                                                    });
                                                })
                                        },
                                    ),
                                )
                            })
                            .when(total > 0, |bar| {
                                bar.child(crate::i18n::tr_format!("{total} 项", "{total} items"))
                            }),
                    ),
            )
    }
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut size = bytes as f64;
    let mut unit = 0;
    while size >= 1024. && unit + 1 < UNITS.len() {
        size /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{size:.1} {}", UNITS[unit])
    }
}
