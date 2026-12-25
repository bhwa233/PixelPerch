use crate::{
    app,
    clipboard::{self, Details, Entry},
    i18n::tr,
    platform::{self, PASTE_FOCUS_BUDGET, PASTE_FOCUS_POLL},
    win_v,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable, Selectable};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::empty::{Empty, EmptyDescription, EmptyHeader};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::kbd::Kbd;
use gpui_kit::component::menu::{ContextMenuExt, DropdownMenu, PopupMenuItem};
use gpui_kit::component::tag::Tag;
use gpui_kit::component::{ActiveTheme, Icon, IndexPath, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// Follow the notes editor's autosave cadence for bursts of clipboard edits.
const DRAFT_AUTOSAVE_DELAY: Duration = Duration::from_millis(600);

pub enum Command {
    Capture(u32, Instant),
    Pin(i64, bool),
    Favorite(i64, bool),
    Remove(i64),
    SetDetails(i64, Details),
    Draft(i64, Option<String>),
    QuitDraft(
        Option<(i64, Option<String>)>,
        async_channel::Sender<crate::storage::Result<()>>,
    ),
    SaveCopy(i64, String),
    Export(i64, PathBuf),
    Merge(Vec<i64>),
    SetExclusions(Vec<String>),
    Paste {
        window: AnyWindowHandle,
        request: u64,
        id: i64,
        plain_only: bool,
    },
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum CollectionFilter {
    #[default]
    History,
    Favorites,
    Text,
    Images,
    Files,
    Pinned,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HistoryRow {
    Header(usize),
    Entry(IndexPath),
    FoldPinned(IndexPath),
}

struct Entries {
    entries: Vec<Entry>,
    sections: [Vec<Option<usize>>; 3],
    rows: Vec<HistoryRow>,
    pinned_expanded: bool,
    hidden_pins: usize,
    query: String,
    collection: CollectionFilter,
    merge_selection: Option<Vec<i64>>,
    selected: Option<IndexPath>,
    commands: async_channel::Sender<Command>,
    request: u64,
    pending_paste: Option<(u64, i64)>,
    paste_on_release: Option<(i64, bool)>,
    paste_error: Option<String>,
}

impl Entries {
    fn filter(&mut self) {
        let query = self.query.to_lowercase();
        self.sections.iter_mut().for_each(Vec::clear);
        let today_threshold =
            chrono::Utc::now().timestamp() - chrono::Duration::days(1).num_seconds();
        for (index, item) in self.entries.iter().enumerate() {
            let matches_collection = match self.collection {
                CollectionFilter::History => !item.archived,
                CollectionFilter::Favorites => item.favorite,
                CollectionFilter::Text => !item.archived && !item.files && item.image.is_none(),
                CollectionFilter::Images => !item.archived && item.image.is_some(),
                CollectionFilter::Files => !item.archived && item.files,
                CollectionFilter::Pinned => !item.archived && item.pinned,
            };
            if matches_collection
                && (item.text.to_lowercase().contains(&query)
                    || item.details.note.to_lowercase().contains(&query)
                    || item
                        .details
                        .tags
                        .iter()
                        .any(|tag| tag.to_lowercase().contains(&query))
                    || item
                        .program
                        .as_ref()
                        .is_some_and(|program| program.to_lowercase().contains(&query)))
            {
                let section = if item.pinned {
                    0
                } else if item
                    .copied_at
                    .is_some_and(|copied_at| copied_at >= today_threshold)
                {
                    1
                } else {
                    2
                };
                self.sections[section].push(Some(index));
            }
        }
        // Pane folds the pinned section after three entries while browsing without a query.
        const PIN_PEEK: usize = 3;
        let pinned = &mut self.sections[0];
        self.hidden_pins = if query.is_empty() && self.collection != CollectionFilter::Pinned {
            pinned.len().saturating_sub(PIN_PEEK)
        } else {
            0
        };
        if self.hidden_pins > 0 {
            if !self.pinned_expanded {
                pinned.truncate(PIN_PEEK);
            }
            pinned.push(None);
        }
        self.rows.clear();
        for (section, items) in self.sections.iter().enumerate() {
            if items.is_empty() {
                continue;
            }
            self.rows.push(HistoryRow::Header(section));
            for (row, item) in items.iter().enumerate() {
                let index = IndexPath::new(row).section(section);
                self.rows.push(match item {
                    Some(_) => HistoryRow::Entry(index),
                    None => HistoryRow::FoldPinned(index),
                });
            }
        }
    }

    fn is_fold_row(&self, index: IndexPath) -> bool {
        self.sections
            .get(index.section)
            .and_then(|rows| rows.get(index.row))
            .is_some_and(Option::is_none)
    }

    fn row_index(&self, index: IndexPath) -> Option<usize> {
        self.rows.iter().position(|row| match *row {
            HistoryRow::Entry(path) | HistoryRow::FoldPinned(path) => path == index,
            HistoryRow::Header(_) => false,
        })
    }

    fn entry(&self, index: IndexPath) -> Option<&Entry> {
        let entry_index = self.sections.get(index.section)?.get(index.row)?.as_ref()?;
        self.entries.get(*entry_index)
    }

    fn index_paths(&self) -> impl Iterator<Item = IndexPath> + '_ {
        self.sections
            .iter()
            .enumerate()
            .flat_map(|(section, rows)| {
                (0..rows.len()).map(move |row| IndexPath::new(row).section(section))
            })
    }

    fn number(&self, index: IndexPath) -> Option<usize> {
        let section_start = usize::from(self.collection != CollectionFilter::Pinned);
        if index.section < section_start || self.entry(index).is_none() {
            return None;
        }
        let number = index.row
            + 1
            + self.sections[section_start..index.section]
                .iter()
                .map(Vec::len)
                .sum::<usize>();
        (number <= 9).then_some(number)
    }

    fn selected_id(&self) -> Option<i64> {
        self.selected
            .and_then(|index| self.entry(index))
            .map(|entry| entry.id)
    }

    fn request_paste(&mut self, plain_only: bool, window: &Window, cx: &mut App) {
        if self.merge_selection.is_none()
            && let Some(entry) = self.selected.and_then(|index| self.entry(index))
        {
            if app::clipboard_over_launcher(cx) {
                app::use_launcher_clipboard_entry(entry.clone(), window, cx);
                return;
            }
            let id = entry.id;
            self.request = self.request.wrapping_add(1);
            self.pending_paste = Some((self.request, id));
            self.paste_error = self
                .commands
                .try_send(Command::Paste {
                    window: window.window_handle(),
                    request: self.request,
                    id,
                    plain_only,
                })
                .err()
                .map(|error| error.to_string());
        }
    }

    fn cancel_paste(&mut self) {
        self.paste_on_release = None;
        self.pending_paste = None;
    }
}

impl HistoryPanel {
    fn render_row(
        &mut self,
        row_ix: usize,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(&row) = self.entries.rows.get(row_ix) else {
            return div().into_any_element();
        };
        match row {
            HistoryRow::Header(section) => self.render_section_header(section, cx),
            HistoryRow::FoldPinned(index) => self.render_fold_pinned(index, cx),
            HistoryRow::Entry(index) => self.render_entry_card(index, cx),
        }
    }

    fn render_section_header(&self, section: usize, cx: &Context<Self>) -> AnyElement {
        let label = [
            tr("已固定", "Pinned"),
            tr("今天", "Today"),
            tr("较早", "Earlier"),
        ][section];
        div()
            .id(("clipboard-section", section))
            .w_full()
            .role(Role::Heading)
            .aria_label(label)
            .h(px(22.))
            .px(px(4.))
            .flex()
            .items_center()
            .text_size(px(11.))
            .font_weight(FontWeight::MEDIUM)
            .text_color(cx.theme().muted_foreground)
            .child(label)
            .into_any_element()
    }

    fn render_fold_pinned(&self, index: IndexPath, cx: &mut Context<Self>) -> AnyElement {
        let is_selected = self.entries.selected == Some(index);
        let (primary, list_active, list_hover, muted) = {
            let t = cx.theme();
            (t.primary, t.list_active, t.list_hover, t.muted_foreground)
        };
        let label = if self.entries.pinned_expanded {
            crate::i18n::tr("收起固定条目", "Show fewer pinned entries").to_owned()
        } else {
            crate::i18n::tr_format!(
                "显示另外 {} 个固定条目",
                "Show {} more pinned entries",
                self.entries.hidden_pins
            )
        };
        div()
            .w_full()
            .pb(px(5.))
            .child(
                div()
                    .id(("clip-fold-pinned", index.row))
                    .w_full()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(if is_selected {
                        primary
                    } else {
                        transparent_black()
                    })
                    .bg(if is_selected {
                        list_active
                    } else {
                        transparent_black()
                    })
                    .when(!is_selected, |el| el.hover(move |s| s.bg(list_hover)))
                    .cursor_pointer()
                    .aria_label(label.clone())
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        if event.pressed_button.is_none() && this.entries.selected != Some(index) {
                            this.entries.selected = Some(index);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        this.entries.selected = Some(index);
                        let secondary =
                            event.modifiers().control || event.modifiers().platform;
                        this.confirm_selected(secondary, window, cx);
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .text_xs()
                            .text_color(muted)
                            .child(Icon::new(IconName::ChevronDown).size(px(14.)))
                            .child(label),
                    ),
            )
            .into_any_element()
    }

    fn render_entry_card(&self, index: IndexPath, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = self.entries.entry(index) else {
            return div().into_any_element();
        };
        let id = entry.id;
        let pinned = entry.pinned;
        let favorite = entry.favorite;
        let archived = entry.archived;
        let is_selected = self.entries.selected == Some(index);
        let number = self.entries.number(index);
        let color_swatch = (!entry.files && entry.image.is_none())
            .then(|| parse_clip_color(&entry.text))
            .flatten();
        let is_code = !entry.files
            && entry.image.is_none()
            && color_swatch.is_none()
            && looks_like_code(&entry.text);
        let is_link = !entry.files
            && entry.image.is_none()
            && (entry.text.starts_with("https://") || entry.text.starts_with("http://"));
        let type_icon = if entry.image.is_some() {
            IconName::Image
        } else if entry.files {
            IconName::Files
        } else if color_swatch.is_some() {
            IconName::Droplet
        } else if is_code {
            IconName::Code
        } else if is_link {
            IconName::Link
        } else {
            IconName::Type
        };
        let program = entry
            .program
            .as_deref()
            .unwrap_or_else(|| tr("未知来源", "Unknown source"));
        let source_icon = entry.program.as_deref().and_then(|program| {
            let stem = Path::new(program).file_stem()?.to_str()?;
            let catalog = app::launcher_catalog(cx)?;
            let shortcut = catalog.read(cx).shortcuts(cx).iter().find(|app| {
                app.name.eq_ignore_ascii_case(stem)
                    || app
                        .path
                        .file_stem()
                        .is_some_and(|name| name.eq_ignore_ascii_case(stem))
            })?;
            catalog.read(cx).shortcut_icon(&shortcut.id(), cx).cloned()
        });
        let age = entry.copied_at.map(|copied_at| {
            let minutes = (chrono::Utc::now().timestamp() - copied_at) / 60;
            if minutes < 1 {
                tr("刚刚", "Just now").to_owned()
            } else if minutes < 60 {
                format!("{minutes}{}", tr(" 分钟前", " min ago"))
            } else if minutes < 1440 {
                format!("{}{}", minutes / 60, tr(" 小时前", " hr ago"))
            } else {
                format!("{}{}", minutes / 1440, tr(" 天前", " days ago"))
            }
        });
        let meta = if let Some(age) = age {
            format!("{program} · {age}")
        } else {
            program.to_owned()
        };
        let commands = self.commands.clone();
        let pin_commands = self.commands.clone();
        let menu_panel = cx.weak_entity();
        let menu_commands = self.commands.clone();
        let menu_details = entry.details.clone();
        let menu_image = entry.image.clone();
        let menu_editable = (!entry.files && entry.image.is_none()).then(|| {
            (
                clipboard::normalize_text(&entry.text),
                entry.draft.clone(),
            )
        });
        let menu_export = (!entry.files).then_some(if entry.image.is_some() {
            "Clipboard image.png"
        } else {
            "Clipboard text.txt"
        });
        let menu_for_launcher = app::clipboard_over_launcher(cx);
        let menu_launcher_entry = (!menu_for_launcher
            && app::host_settings(cx).module_enabled(crate::settings::ModuleId::Launcher))
        .then(|| entry.clone());

        let (
            primary,
            border,
            group_box,
            list_active,
            list_hover,
            foreground,
            muted,
            secondary,
            success,
            warning,
            mono_font,
        ) = {
            let t = cx.theme();
            (
                t.primary,
                t.border,
                t.group_box,
                t.list_active,
                t.list_hover,
                t.foreground,
                t.muted_foreground,
                t.secondary,
                t.success,
                t.warning,
                t.mono_font_family.clone(),
            )
        };

        let note = entry.details.note.clone();
        let tag_items: Vec<String> = entry.details.tags.clone();
        let preview = if let Some(path) = entry.image.clone() {
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .w(px(56.))
                        .h(px(34.))
                        .flex_shrink_0()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(border)
                        .bg(secondary)
                        .overflow_hidden()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(img(path).size_full().object_fit(ObjectFit::Contain)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            div()
                                .font_family(mono_font.clone())
                                .text_size(px(12.))
                                .text_color(foreground)
                                .truncate()
                                .child(entry.text.clone()),
                        )
                        .child(
                            div()
                                .px(px(5.))
                                .py(px(1.))
                                .rounded(px(4.))
                                .bg(secondary)
                                .text_size(px(10.))
                                .text_color(success)
                                .child("OCR"),
                        ),
                )
        } else if let Some(swatch) = color_swatch {
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    div()
                        .size(px(20.))
                        .flex_shrink_0()
                        .rounded(px(4.))
                        .border_1()
                        .border_color(border)
                        .bg(swatch),
                )
                .child(
                    div()
                        .font_family(mono_font.clone())
                        .text_size(px(12.5))
                        .text_color(foreground)
                        .truncate()
                        .child(entry.text.trim().to_owned()),
                )
                .when(!note.is_empty(), |row| {
                    row.child(
                        div()
                            .px(px(5.))
                            .py(px(1.))
                            .rounded(px(4.))
                            .bg(secondary)
                            .text_size(px(10.5))
                            .text_color(muted)
                            .truncate()
                            .child(note.clone()),
                    )
                })
        } else if entry.files {
            let files: Vec<&str> = entry
                .text
                .lines()
                .filter(|line| !line.trim().is_empty())
                .collect();
            let first = files.first().copied().unwrap_or(entry.text.as_str());
            let count_label = crate::i18n::tr_format!("{} 个文件", "{} files", files.len().max(1));
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(px(6.))
                .min_w_0()
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(foreground)
                        .flex_shrink_0()
                        .child(count_label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .font_family(mono_font.clone())
                        .text_size(px(11.5))
                        .text_color(muted)
                        .truncate()
                        .child(first.to_owned()),
                )
        } else {
            let normalized = clipboard::normalize_text(&entry.text);
            let trimmed = normalized.trim_matches('\n');
            let preview_text = if trimmed.is_empty() {
                normalized
            } else {
                trimmed.to_owned()
            };
            div()
                .w_full()
                .min_w_0()
                .when(is_code || is_link, |el| {
                    el.font_family(mono_font.clone())
                        .text_size(px(12.))
                        .line_height(px(17.))
                })
                .when(!is_code && !is_link, |el| {
                    el.text_size(px(13.)).line_height(px(18.))
                })
                .text_color(foreground)
                .text_ellipsis()
                .line_clamp(5)
                .child(preview_text)
        };
        let show_meta_tags = color_swatch.is_none() && (!note.is_empty() || !tag_items.is_empty());

        let card_body = div()
            .id(("clip-card", id as usize))
            .w_full()
            .px(px(10.))
            .py(px(5.))
            .rounded(px(6.))
            .bg(if is_selected { list_active } else { group_box })
            .border_1()
            .border_color(if is_selected { primary } else { border })
            .when(!is_selected, |el| el.hover(move |s| s.bg(list_hover)))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(px(20.))
                    .child(if let Some(icon) = source_icon {
                        img(icon)
                            .size(px(13.))
                            .object_fit(ObjectFit::Contain)
                            .into_any_element()
                    } else {
                        Icon::new(IconName::AppWindow)
                            .size(px(13.))
                            .text_color(muted)
                            .into_any_element()
                    })
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.))
                            .text_color(muted)
                            .child(meta),
                    )
                    .when_some(self.entries.merge_selection.as_ref(), |row, selected| {
                        row.child(
                            Checkbox::new(("merge-item", id as usize))
                                .checked(selected.contains(&id))
                                .accessibility_label(crate::i18n::tr_format!(
                                    "选择条目 {}",
                                    "Select item {}",
                                    index.row + 1
                                ))
                                .on_change(cx.listener(move |this, checked, _, cx| {
                                    if let Some(selected) = &mut this.entries.merge_selection {
                                        if *checked {
                                            if !selected.contains(&id) {
                                                selected.push(id);
                                            }
                                        } else {
                                            selected.retain(|&selected_id| selected_id != id);
                                        }
                                        cx.notify();
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new(("clip-favorite", id as usize))
                            .icon(IconName::Bookmark)
                            .ghost()
                            .w(px(20.))
                            .h(px(20.))
                            .when(favorite, |b| b.text_color(warning))
                            .when(!favorite, |b| b.opacity(0.45))
                            .selected(favorite)
                            .tooltip(if favorite {
                                crate::i18n::tr("取消收藏", "Remove favorite")
                            } else {
                                crate::i18n::tr("添加收藏", "Add favorite")
                            })
                            .accessibility_label(if favorite {
                                crate::i18n::tr("取消收藏", "Remove favorite")
                            } else {
                                crate::i18n::tr("添加收藏", "Add favorite")
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let _ = commands.try_send(Command::Favorite(id, !favorite));
                            }),
                    )
                    .child(
                        Button::new(("clip-pin", id as usize))
                            .icon(IconName::Pin)
                            .ghost()
                            .w(px(20.))
                            .h(px(20.))
                            .when(pinned, |b| b.text_color(primary))
                            .when(!pinned, |b| b.opacity(0.45))
                            .selected(pinned)
                            .tooltip(if pinned {
                                crate::i18n::tr("取消固定", "Unpin")
                            } else {
                                crate::i18n::tr("固定", "Pin")
                            })
                            .accessibility_label(if pinned {
                                crate::i18n::tr("取消固定", "Unpin")
                            } else {
                                crate::i18n::tr("固定", "Pin")
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let _ = pin_commands.try_send(Command::Pin(id, !pinned));
                            }),
                    )
                    .when_some(number, |row, number| {
                        row.child(Kbd::label(format!("Alt {number}")))
                    })
                    .child(
                        div()
                            .size(px(18.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .rounded(px(4.))
                            .border_1()
                            .border_color(border)
                            .child(Icon::new(type_icon).size(px(12.)).text_color(muted)),
                    ),
            )
            .child(preview)
            .when(show_meta_tags, |row| {
                row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .overflow_hidden()
                        .when(!note.is_empty(), |el| {
                            el.child(
                                div()
                                    .text_size(px(10.5))
                                    .text_color(muted)
                                    .truncate()
                                    .child(note),
                            )
                        })
                        .children(tag_items.into_iter().map(|tag| {
                            Tag::secondary()
                                .small()
                                .outline()
                                .rounded_full()
                                .child(format!("#{tag}"))
                        })),
                )
            })
            .context_menu(move |menu, _, _| {
                let mut menu = menu
                    .item(
                        PopupMenuItem::new(if menu_for_launcher {
                            tr("填充启动器", "Fill launcher")
                        } else {
                            tr("粘贴", "Paste")
                        })
                        .icon(Icon::new(IconName::Clipboard))
                        .on_click({
                            let panel = menu_panel.clone();
                            move |_, window, cx| {
                                let _ = panel.update(cx, |panel, cx| {
                                    panel.paste_entry(index, false, window, cx);
                                });
                            }
                        }),
                    );
                if !menu_for_launcher {
                    menu = menu.item(
                        PopupMenuItem::new(tr("纯文本粘贴", "Paste as plain text"))
                            .icon(Icon::new(IconName::Type))
                            .on_click({
                                let panel = menu_panel.clone();
                                move |_, window, cx| {
                                    let _ = panel.update(cx, |panel, cx| {
                                        panel.paste_entry(index, true, window, cx);
                                    });
                                }
                            }),
                    );
                }
                menu = menu
                    .separator()
                    .item(
                        PopupMenuItem::new(if pinned {
                            tr("取消固定", "Unpin")
                        } else {
                            tr("固定", "Pin")
                        })
                        .icon(Icon::new(IconName::Pin))
                        .on_click({
                            let commands = menu_commands.clone();
                            move |_, _, _| {
                                let _ = commands.try_send(Command::Pin(id, !pinned));
                            }
                        }),
                    )
                    .item(
                        PopupMenuItem::new(if favorite {
                            tr("取消收藏", "Remove favorite")
                        } else {
                            tr("添加收藏", "Add favorite")
                        })
                        .icon(Icon::new(IconName::Bookmark))
                        .on_click({
                            let commands = menu_commands.clone();
                            move |_, _, _| {
                                let _ = commands.try_send(Command::Favorite(id, !favorite));
                            }
                        }),
                    );
                if let Some((original, draft)) = &menu_editable {
                    let original = original.clone();
                    let draft = draft.clone();
                    let panel = menu_panel.clone();
                    menu = menu.item(
                        PopupMenuItem::new(tr("编辑文字", "Edit text"))
                            .icon(Icon::new(IconName::FilePen))
                            .on_click(move |_, window, cx| {
                                let _ = panel.update(cx, |panel, cx| {
                                    panel.open_text_editor(
                                        id,
                                        original.clone(),
                                        draft.clone(),
                                        window,
                                        cx,
                                    );
                                });
                            }),
                    );
                }
                {
                    let details = menu_details.clone();
                    let panel = menu_panel.clone();
                    menu = menu.item(
                        PopupMenuItem::new(tr("编辑详情", "Edit details"))
                            .icon(Icon::new(IconName::Pencil))
                            .on_click(move |_, window, cx| {
                                let _ = panel.update(cx, |panel, cx| {
                                    panel.open_details(id, &details, window, cx);
                                });
                            }),
                    );
                }
                if let Some(path) = &menu_image {
                    let path = path.clone();
                    let panel = menu_panel.clone();
                    menu = menu.item(
                        PopupMenuItem::new(tr("OCR 识字", "Recognize text"))
                            .icon(Icon::new(IconName::FileText))
                            .on_click(move |_, window, cx| {
                                let _ = panel.update(cx, |panel, cx| {
                                    panel.cancel_paste(cx);
                                });
                                app::recognize_clipboard_image(path.clone(), window, cx);
                            }),
                    );
                }
                if let Some(launcher_item) = &menu_launcher_entry {
                    let launcher_item = launcher_item.clone();
                    let panel = menu_panel.clone();
                    menu = menu.item(
                        PopupMenuItem::new(tr("发送到启动器", "Send to Launcher"))
                            .icon(Icon::new(IconName::Search))
                            .on_click(move |_, window, cx| {
                                let _ = panel.update(cx, |panel, cx| {
                                    panel.cancel_paste(cx);
                                });
                                app::use_launcher_clipboard_entry(
                                    launcher_item.clone(),
                                    window,
                                    cx,
                                );
                            }),
                    );
                }
                if let Some(filename) = menu_export {
                    let panel = menu_panel.clone();
                    menu = menu.item(
                        PopupMenuItem::new(tr("导出条目", "Export entry"))
                            .icon(Icon::new(IconName::Download))
                            .on_click(move |_, _, cx| {
                                let _ = panel.update(cx, |panel, cx| {
                                    panel.export_entry(id, filename, cx);
                                });
                            }),
                    );
                }
                menu.separator().item(
                    PopupMenuItem::new(if archived {
                        tr("永久删除", "Delete permanently")
                    } else {
                        tr("删除", "Delete")
                    })
                    .icon(Icon::new(IconName::Trash))
                    .danger()
                    .on_click({
                        let commands = menu_commands.clone();
                        move |_, _, _| {
                            let _ = commands.try_send(Command::Remove(id));
                        }
                    }),
                )
            });

        div()
            .w_full()
            .pb(px(5.))
            .child(
                div()
                    .id(("clip-row", id as usize))
                    .w_full()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .role(Role::Group)
                    .aria_label(entry.text.clone())
                    .on_mouse_move(cx.listener(move |this, event: &MouseMoveEvent, _, cx| {
                        if event.pressed_button.is_none() && this.entries.selected != Some(index) {
                            this.entries.selected = Some(index);
                            cx.notify();
                        }
                    }))
                    .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                        this.entries.selected = Some(index);
                        let secondary =
                            event.modifiers().control || event.modifiers().platform;
                        this.confirm_selected(secondary, window, cx);
                    }))
                    .child(card_body),
            )
            .into_any_element()
    }

    fn sync_list_state(&self, reset_scroll: bool) {
        let count = self.entries.rows.len();
        let prev_top = (!reset_scroll).then(|| self.list_state.logical_scroll_top());
        self.list_state.reset_with_uniform_height(count, px(54.));
        if let Some(mut top) = prev_top
            && count > 0
        {
            if top.item_ix >= count {
                top = ListOffset {
                    item_ix: count - 1,
                    offset_in_item: px(0.),
                };
            }
            self.list_state.scroll_to(top);
        }
    }

    fn reveal_selected(&self, moving_up: bool) {
        let Some(index) = self.entries.selected else {
            return;
        };
        let Some(mut row_ix) = self.entries.row_index(index) else {
            return;
        };
        if moving_up
            && index.row == 0
            && row_ix > 0
            && matches!(
                self.entries.rows.get(row_ix - 1),
                Some(HistoryRow::Header(_))
            )
        {
            row_ix -= 1;
        }
        self.list_state.scroll_to_reveal_item(row_ix);
    }

    fn confirm_selected(
        &mut self,
        secondary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !secondary {
            if let Some(index) = self.entries.selected
                && self.entries.is_fold_row(index)
            {
                self.entries.pinned_expanded = !self.entries.pinned_expanded;
                self.entries.filter();
                let fold = self.entries.sections[0].len() - 1;
                self.entries.selected = Some(IndexPath::new(fold));
                self.sync_list_state(false);
                self.reveal_selected(false);
            } else {
                self.entries.request_paste(false, window, cx);
            }
        }
        cx.notify();
    }
}

pub struct HistoryPanel {
    entries: Entries,
    list_state: ListState,
    search: Entity<InputState>,
    _search_changes: Subscription,
    _history_keys: Subscription,
    _activation: Subscription,
    commands: async_channel::Sender<Command>,
    error: Option<String>,
    exclusions: Vec<String>,
    exclusion_editor: Entity<TextareaState>,
    editing_exclusions: bool,
    saving_exclusions: bool,
    editing_details: Option<(i64, Vec<String>)>,
    saving_details: bool,
    note_editor: Entity<TextareaState>,
    tag_editor: Entity<InputState>,
    text_editor: Entity<TextareaState>,
    editing_text: Option<(i64, String)>,
    saving_copy: bool,
    draft_task: Option<Task<()>>,
    exporting: bool,
    win_v: Option<async_channel::Sender<win_v::Action>>,
    win_v_state: win_v::State,
    win_v_registered: bool,
    changing_win_v: bool,
    win_v_error: Option<String>,
    merging: bool,
    probe: bool,
    _draft_changes: Subscription,
}

impl HistoryPanel {
    pub fn new(
        window: &mut Window,
        commands: async_channel::Sender<Command>,
        win_v: Option<async_channel::Sender<win_v::Action>>,
        probe: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let entries = Entries {
            entries: Vec::new(),
            sections: Default::default(),
            rows: Vec::new(),
            pinned_expanded: false,
            hidden_pins: 0,
            query: String::new(),
            collection: CollectionFilter::History,
            merge_selection: None,
            selected: None,
            commands: commands.clone(),
            request: 0,
            pending_paste: None,
            paste_on_release: None,
            paste_error: None,
        };
        let list_state = ListState::new(0, ListAlignment::Top, px(300.));
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tr("搜索剪贴板", "Search clipboard"))
        });
        let search_changes = cx.subscribe_in(&search, window, |view, search, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                let query = search.read(cx).value().trim().to_owned();
                view.change_query(query, window, cx);
            }
        });
        let window_id = window.window_handle().window_id();
        let panel = cx.weak_entity();
        let history_keys = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() == window_id
                && !event
                    .context_stack
                    .iter()
                    .any(|context| context.contains("PopupMenu"))
                && panel
                    .update(cx, |view, cx| {
                        view.handle_history_key(&event.keystroke, false, window, cx)
                    })
                    .unwrap_or(false)
            {
                window.prevent_default();
                cx.stop_propagation();
            }
        });
        let activation = cx.observe_window_activation(window, |panel, window, cx| {
            let finishing_paste = panel.entries.pending_paste.is_some()
                && app::clipboard_target_is_foreground(window, cx);
            if !panel.probe
                && !window.is_window_active()
                && platform::visible(window)
                && !panel.exporting
                && !finishing_paste
            {
                let over_launcher = app::clipboard_over_launcher(cx);
                panel.cancel_paste(cx);
                panel.flush_draft(cx);
                app::dismiss(window, cx, false);
                if over_launcher {
                    app::dismiss_launcher_if_blurred(cx);
                }
            }
        });
        let exclusion_editor = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(crate::i18n::tr(
                "每行一个可执行文件名称",
                "One executable name per line",
            ))
        });
        let note_editor = cx.new(|cx| {
            TextareaState::new(window, cx).placeholder(crate::i18n::tr("备注", "Remark"))
        });
        let tag_editor =
            cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::tr("标签", "Tags")));
        let text_editor = cx.new(|cx| TextareaState::new(window, cx));
        let draft_changes = cx.subscribe(&text_editor, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) && this.editing_text.is_some() {
                let delay = cx.background_executor().timer(DRAFT_AUTOSAVE_DELAY);
                this.draft_task = Some(cx.spawn(async move |view, cx| {
                    delay.await;
                    let _ = view.update(cx, |view, cx| view.flush_draft(cx));
                }));
                cx.notify();
            }
        });
        Self {
            entries,
            list_state,
            search,
            _search_changes: search_changes,
            _history_keys: history_keys,
            _activation: activation,
            commands,
            error: None,
            exclusions: Vec::new(),
            exclusion_editor,
            editing_exclusions: false,
            saving_exclusions: false,
            editing_details: None,
            saving_details: false,
            note_editor,
            tag_editor,
            text_editor,
            editing_text: None,
            saving_copy: false,
            draft_task: None,
            exporting: false,
            win_v,
            win_v_state: win_v::State::default(),
            win_v_registered: false,
            changing_win_v: false,
            win_v_error: None,
            merging: false,
            probe,
            _draft_changes: draft_changes,
        }
    }

    pub fn update_exclusions(
        &mut self,
        result: crate::storage::Result<Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        self.saving_exclusions = false;
        match result {
            Ok(exclusions) => {
                self.exclusions = exclusions;
                self.editing_exclusions = false;
                self.error = None;
            }
            Err(error) => self.error = Some(error.to_string()),
        }
        cx.notify();
    }

    pub fn cancel_paste(&mut self, _cx: &mut Context<Self>) {
        self.entries.cancel_paste();
    }

    pub fn finish_details(&mut self, success: bool, cx: &mut Context<Self>) {
        self.saving_details = false;
        if success {
            self.editing_details = None;
        }
        cx.notify();
    }

    pub fn finish_text_copy(&mut self, success: bool, cx: &mut Context<Self>) {
        self.saving_copy = false;
        if success {
            self.editing_text = None;
            self.draft_task = None;
        }
        cx.notify();
    }

    pub fn flush_draft(&mut self, cx: &mut Context<Self>) {
        self.draft_task = None;
        if let Some((id, draft)) = self.current_draft(cx)
            && let Err(error) = self.commands.try_send(Command::Draft(id, draft))
        {
            self.error = Some(error.to_string());
            cx.notify();
        }
    }

    fn current_draft(&self, cx: &App) -> Option<(i64, Option<String>)> {
        let (id, initial) = self.editing_text.as_ref().filter(|_| !self.saving_copy)?;
        let text = self.text_editor.read(cx).value().to_string();
        Some((*id, (text != *initial).then_some(text)))
    }

    pub fn flush_for_quit(
        &mut self,
        cx: &mut Context<Self>,
    ) -> crate::storage::Result<async_channel::Receiver<crate::storage::Result<()>>> {
        self.cancel_paste(cx);
        self.draft_task = None;
        let (sender, result) = async_channel::bounded(1);
        self.commands
            .try_send(Command::QuitDraft(self.current_draft(cx), sender))
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        Ok(result)
    }

    pub fn quit_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    pub fn finish_export(&mut self, result: crate::storage::Result<()>, cx: &mut Context<Self>) {
        self.exporting = false;
        self.error = result.err().map(|error| error.to_string());
        cx.notify();
    }

    pub(crate) fn configure_win_v(&mut self, action: win_v::Action, cx: &mut Context<Self>) {
        if let Some(sender) = &self.win_v {
            match sender.try_send(action) {
                Ok(()) => {
                    self.changing_win_v = true;
                    self.win_v_error = None;
                }
                Err(error) => self.win_v_error = Some(error.to_string()),
            }
            cx.notify();
        }
    }

    pub(crate) fn unified_preferences(&self) -> (Vec<String>, win_v::State, bool) {
        (self.exclusions.clone(), self.win_v_state, self.changing_win_v || self.saving_exclusions)
    }

    pub(crate) fn unified_exclusions(&mut self, programs: Vec<String>, cx: &mut Context<Self>) -> Result<(), String> {
        self.commands.try_send(Command::SetExclusions(programs)).map_err(|error| error.to_string())?;
        self.saving_exclusions = true;
        cx.notify();
        Ok(())
    }

    pub fn finish_win_v(
        &mut self,
        state: win_v::State,
        registered: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.win_v_state = state;
        self.win_v_registered = registered;
        self.changing_win_v = false;
        self.win_v_error = error;
        cx.notify();
    }

    pub fn finish_merge(&mut self, success: bool, cx: &mut Context<Self>) {
        self.merging = false;
        if success {
            self.entries.merge_selection = None;
        }
        cx.notify();
    }

    fn paste_entry(
        &mut self,
        index: IndexPath,
        plain_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.entries.selected = Some(index);
        self.entries.cancel_paste();
        self.entries.request_paste(plain_only, window, cx);
        cx.notify();
    }

    fn open_text_editor(
        &mut self,
        id: i64,
        original: String,
        draft: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_paste(cx);
        self.text_editor.update(cx, |editor, cx| {
            editor.set_value(draft.unwrap_or_else(|| original.clone()), window, cx);
            editor.focus(window, cx);
        });
        self.editing_text = Some((id, original));
        self.error = None;
        cx.notify();
    }

    fn export_entry(&mut self, id: i64, name: &'static str, cx: &mut Context<Self>) {
        if self.exporting {
            return;
        }
        self.cancel_paste(cx);
        let pick = cx.prompt_for_new_path(Path::new(""), Some(name));
        self.exporting = true;
        cx.spawn(async move |view, cx| {
            let selection = pick
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            let _ = view.update(cx, |view, cx| {
                match selection {
                    Ok(Some(path)) => {
                        if let Err(error) = view.commands.try_send(Command::Export(id, path)) {
                            view.exporting = false;
                            view.error = Some(error.to_string());
                        }
                    }
                    Ok(None) => view.exporting = false,
                    Err(error) => {
                        view.exporting = false;
                        view.error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub(crate) fn reset_on_open(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.set_value("", window, cx));
        self.entries.query.clear();
        self.search.read(cx).focus_handle(cx).focus(window, cx);
        self.change_collection(CollectionFilter::History, window, cx);
    }

    pub(crate) fn handle_routed_key(
        &mut self,
        action: usize,
        number: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut modifiers = Modifiers::default();
        // Action values are defined by Pane.Native/PanelKeys.h.
        let key = match action {
            1 => "up",
            2 => "down",
            3 => "enter",
            4 => {
                if let Some(index) = self.entries.selected
                    && self.entries.is_fold_row(index)
                {
                    self.confirm_selected(false, window, cx);
                } else {
                    self.entries.request_paste(true, window, cx);
                    cx.notify();
                }
                return;
            }
            5 if (1..=9).contains(&number) => {
                modifiers.alt = true;
                ["1", "2", "3", "4", "5", "6", "7", "8", "9"][number - 1]
            }
            6 => {
                modifiers.control = true;
                "p"
            }
            7 => "tab",
            8 => "escape",
            9 => {
                self.search.read(cx).focus_handle(cx).focus(window, cx);
                app::engage_clipboard(window, cx, true);
                return;
            }
            _ => return,
        };
        let keystroke = Keystroke {
            modifiers,
            key: key.to_owned(),
            key_char: None,
        };
        self.handle_history_key(&keystroke, true, window, cx);
    }

    fn change_query(&mut self, query: String, _window: &mut Window, cx: &mut Context<Self>) {
        if self.entries.query == query {
            return;
        }
        self.entries.cancel_paste();
        self.entries.query = query;
        self.entries.filter();
        let selected = self.entries.index_paths().next();
        self.entries.selected = selected;
        self.sync_list_state(true);
        cx.notify();
    }

    fn handle_history_key(
        &mut self,
        keystroke: &Keystroke,
        routed: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.editing_text.is_some() || self.editing_details.is_some() || self.editing_exclusions
        {
            return false;
        }
        let modifiers = keystroke.modifiers;
        let plain_key =
            !modifiers.control && !modifiers.alt && !modifiers.platform && !modifiers.shift;
        match keystroke.key.as_str() {
            "escape" if plain_key => {
                if !self.search.read(cx).value().is_empty() {
                    self.search
                        .update(cx, |search, cx| search.set_value("", window, cx));
                    self.change_query(String::new(), window, cx);
                } else {
                    self.cancel_paste(cx);
                    if self.probe {
                        app::close_probe(window, cx);
                    } else {
                        app::dismiss(window, cx, true);
                    }
                }
                true
            }
            "p" if modifiers.control
                && !modifiers.alt
                && !modifiers.platform
                && !modifiers.shift =>
            {
                if let Some(entry) = self
                    .entries
                    .selected
                    .and_then(|index| self.entries.entry(index))
                {
                    let _ = self
                        .commands
                        .try_send(Command::Pin(entry.id, !entry.pinned));
                }
                true
            }
            "up" | "down" if plain_key => {
                let current = self.entries.selected;
                let moving_up = keystroke.key == "up";
                let selection = if !moving_up {
                    self.entries.index_paths().find(|index| {
                        current.is_none_or(|current| {
                            (index.section, index.row) > (current.section, current.row)
                        })
                    })
                } else {
                    self.entries
                        .index_paths()
                        .take_while(|index| {
                            current.is_some_and(|current| {
                                (index.section, index.row) < (current.section, current.row)
                            })
                        })
                        .last()
                };
                if let Some(selection) = selection {
                    self.entries.selected = Some(selection);
                    self.reveal_selected(moving_up);
                    cx.notify();
                }
                true
            }
            "tab"
                if plain_key
                    && app::host_settings(cx)
                        .module_enabled(crate::settings::ModuleId::Launcher) =>
            {
                let entry = self
                    .entries
                    .selected
                    .and_then(|index| self.entries.entry(index))
                    .cloned();
                if let Some(entry) = entry {
                    self.cancel_paste(cx);
                    app::use_launcher_clipboard_entry(entry, window, cx);
                    true
                } else {
                    false
                }
            }
            "enter" if plain_key => {
                self.confirm_selected(false, window, cx);
                true
            }
            key if modifiers.alt
                && !modifiers.control
                && !modifiers.platform
                && !modifiers.shift =>
            {
                let Ok(number @ 1..=9) = key.parse::<usize>() else {
                    return false;
                };
                let selection = self
                    .entries
                    .index_paths()
                    .find(|&index| self.entries.number(index) == Some(number));
                if let Some(selection) = selection {
                    self.entries.selected = Some(selection);
                    self.entries.cancel_paste();
                    if routed || app::clipboard_over_launcher(cx) {
                        self.entries.request_paste(false, window, cx);
                    } else {
                        self.entries.paste_on_release =
                            self.entries.selected_id().map(|id| (id, false));
                    }
                    cx.notify();
                }
                true
            }
            _ => false,
        }
    }

    fn change_collection(
        &mut self,
        collection: CollectionFilter,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.entries.cancel_paste();
        self.entries.collection = collection;
        self.entries.pinned_expanded = false;
        self.entries.filter();
        let selected = self.entries.index_paths().next();
        self.entries.selected = selected;
        self.sync_list_state(true);
        cx.notify();
    }

    fn open_details(
        &mut self,
        id: i64,
        details: &Details,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.cancel_paste(cx);
        self.note_editor.update(cx, |editor, cx| {
            editor.set_value(details.note.clone(), window, cx);
            editor.focus(window, cx);
        });
        self.tag_editor.update(cx, |editor, cx| {
            editor.set_value(details.tags.join(", "), window, cx);
        });
        self.editing_details = Some((id, details.groups.clone()));
        self.error = None;
        cx.notify();
    }

    pub fn finish_paste(
        &mut self,
        request: u64,
        result: crate::storage::Result<platform::clipboard::Paste>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !platform::has_foreground(window) && platform::modifiers_held() {
            cx.spawn_in(window, async move |view, cx| {
                let mut result = Some(result);
                loop {
                    let keep_waiting = cx.update(|window, cx| {
                        view.update(cx, |panel, cx| {
                            let entries = &panel.entries;
                            if !platform::visible(window)
                                || !entries.pending_paste.is_some_and(|(pending, id)| {
                                    pending == request && entries.selected_id() == Some(id)
                                })
                                || !app::clipboard_has_paste_focus(window, cx)
                            {
                                return false;
                            }
                            if platform::modifiers_held() {
                                return true;
                            }
                            panel.finish_paste(request, result.take().unwrap(), window, cx);
                            false
                        })
                    });
                    if !matches!(keep_waiting, Ok(Ok(true))) {
                        break;
                    }
                    cx.background_executor().timer(PASTE_FOCUS_POLL).await;
                }
            })
            .detach();
            return;
        }
        let target = (|| {
            let (pending, id) = self.entries.pending_paste?;
            if pending != request {
                return None;
            }
            if self.entries.selected_id() != Some(id)
                || !platform::visible(window)
                || !app::clipboard_has_paste_focus(window, cx)
            {
                self.entries.pending_paste = None;
                return None;
            }
            match result.and_then(|content| Ok(app::begin_clipboard_paste(window, content, cx)?)) {
                Ok(target) => Some((id, target)),
                Err(error) => {
                    self.entries.pending_paste = None;
                    self.entries.paste_error = Some(error.to_string());
                    cx.notify();
                    None
                }
            }
        })();
        if let Some((id, target)) = target {
            cx.spawn_in(window, async move |view, cx| {
                let deadline = Instant::now() + PASTE_FOCUS_BUDGET;
                loop {
                    let state = cx.update(|window, cx| {
                        view.update(cx, |panel, cx| {
                            let entries = &mut panel.entries;
                            if entries.pending_paste != Some((request, id)) {
                                return true;
                            }
                            if entries.selected_id() != Some(id) || !platform::visible(window) {
                                entries.pending_paste = None;
                                return true;
                            }
                            let result = match target.ready(window) {
                                Ok(true) => target.send(),
                                Ok(false) if Instant::now() < deadline => return false,
                                Ok(false) => Err(std::io::Error::other(crate::i18n::tr(
                                    "Windows 未激活粘贴目标",
                                    "Windows did not activate the paste target",
                                ))),
                                Err(error) => Err(error),
                            };
                            entries.pending_paste = None;
                            entries.paste_error = match result {
                                Ok(()) => {
                                    app::dismiss(window, cx, false);
                                    None
                                }
                                Err(error) => Some(error.to_string()),
                            };
                            cx.notify();
                            true
                        })
                    });
                    if !matches!(state, Ok(Ok(false))) {
                        break;
                    }
                    cx.background_executor().timer(PASTE_FOCUS_POLL).await;
                }
            })
            .detach();
        }
    }

    pub fn update_entries(
        &mut self,
        result: crate::storage::Result<Vec<Entry>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.set_entries(result, None, window, cx);
    }

    pub fn set_entries(
        &mut self,
        result: crate::storage::Result<Vec<Entry>>,
        preferred: Option<i64>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = match result {
            Ok(entries) => {
                let selected_id = preferred.or_else(|| self.entries.selected_id());
                self.entries.entries = entries;
                self.entries.filter();
                let selected = self
                    .entries
                    .index_paths()
                    .find(|&index| {
                        self.entries
                            .entry(index)
                            .is_some_and(|entry| Some(entry.id) == selected_id)
                    })
                    .or_else(|| self.entries.index_paths().next());
                self.entries.selected = selected;
                self.sync_list_state(false);
                if preferred.is_some() {
                    self.reveal_selected(false);
                }
                None
            }
            Err(error) => Some(error.to_string()),
        };
        cx.notify();
    }
}

impl Render for HistoryPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::i18n::refresh_placeholder!(
            self.search,
            tr("搜索剪贴板", "Search clipboard"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.exclusion_editor,
            crate::i18n::tr("每行一个可执行文件名称", "One executable name per line",),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.note_editor,
            crate::i18n::tr("备注", "Remark"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.tag_editor,
            crate::i18n::tr("标签", "Tags"),
            window,
            cx
        );

        if let Some((id, original)) = &self.editing_text {
            let draft = self.text_editor.read(cx).value().to_string();
            let unavailable = self.saving_copy || draft.trim().is_empty() || draft == *original;
            let id = *id;
            return crate::ui::form_with_tab_navigation()
                .id("clipboard-text-editor")
                .size_full()
                .bg(cx.theme().background)
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(
                            Button::new("text-back")
                                .icon(IconName::ArrowLeft)
                                .ghost()
                                .tooltip(crate::i18n::tr("返回历史", "Back to history"))
                                .accessibility_label(crate::i18n::tr("返回历史", "Back to history"))
                                .disabled(self.saving_copy)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.flush_draft(cx);
                                    this.editing_text = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("clipboard-text-launcher")
                                .icon(IconName::Search)
                                .ghost()
                                .tooltip(crate::i18n::tr("发送到启动器", "Send to Launcher"))
                                .accessibility_label(crate::i18n::tr(
                                    "发送到启动器",
                                    "Send to Launcher",
                                ))
                                .disabled(draft.trim().is_empty())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let text = this.text_editor.read(cx).value().to_string();
                                    this.flush_draft(cx);
                                    app::dismiss(window, cx, false);
                                    app::launcher_text(text, cx);
                                })),
                        )
                        .child(
                            Button::new("save-copy")
                                .label(crate::i18n::tr("保存为新条目", "Save as new entry"))
                                .disabled(unavailable)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.flush_draft(cx);
                                    let draft = this.text_editor.read(cx).value().to_string();
                                    match this.commands.try_send(Command::SaveCopy(id, draft)) {
                                        Ok(()) => this.saving_copy = true,
                                        Err(error) => this.error = Some(error.to_string()),
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    div().flex_1().min_h_0().child(
                        crate::field_style::hover(&self.text_editor, Textarea::new(&self.text_editor)
                            .aria_label(crate::i18n::tr("剪贴板文本", "Clipboard text"))
                            .size_full()
                            .disabled(self.saving_copy)),
                    ),
                )
                .when_some(self.error.clone(), |panel, error| {
                    panel.child(div().text_sm().child(error))
                });
        }
        if let Some((id, preserved_groups)) = self.editing_details.clone() {
            return crate::ui::form_with_tab_navigation()
                .id("clipboard-details")
                .size_full()
                .bg(cx.theme().background)
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(crate::i18n::tr("剪贴板详情", "Clipboard details"))
                .child(crate::field_style::hover(&self.tag_editor, Input::new(&self.tag_editor).disabled(self.saving_details)))
                .child(
                    div().flex_1().min_h_0().child(
                        crate::field_style::hover(&self.note_editor, Textarea::new(&self.note_editor)
                            .size_full()
                            .disabled(self.saving_details)),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("cancel-details")
                                .label(crate::i18n::tr("取消", "Cancel"))
                                .disabled(self.saving_details)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.editing_details = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("save-details")
                                .primary()
                                .label(crate::i18n::tr("保存详情", "Save details"))
                                .disabled(self.saving_details)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let parse = |input: &InputState| {
                                        let mut names: Vec<String> = Vec::new();
                                        let value = input.value();
                                        for name in value
                                            .split([',', '\u{ff0c}'])
                                            .map(str::trim)
                                            .filter(|name| !name.is_empty())
                                        {
                                            if !names
                                                .iter()
                                                .any(|saved| saved.eq_ignore_ascii_case(name))
                                            {
                                                names.push(name.to_owned());
                                            }
                                        }
                                        names
                                    };
                                    let details = Details {
                                        note: this.note_editor.read(cx).value().to_string(),
                                        tags: parse(this.tag_editor.read(cx)),
                                        groups: preserved_groups.clone(),
                                    };
                                    match this.commands.try_send(Command::SetDetails(id, details)) {
                                        Ok(()) => this.saving_details = true,
                                        Err(error) => this.error = Some(error.to_string()),
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .when_some(self.error.clone(), |panel, error| {
                    panel.child(div().text_sm().child(error))
                });
        }
        if self.editing_exclusions {
            return crate::ui::form_with_tab_navigation()
                .id("clipboard-exclusions")
                .size_full()
                .bg(cx.theme().background)
                .flex()
                .flex_col()
                .gap_2()
                .p_3()
                .child(crate::i18n::tr("排除程序", "Excluded programs"))
                .child(
                    div().flex_1().min_h_0().child(
                        crate::field_style::hover(&self.exclusion_editor, Textarea::new(&self.exclusion_editor)
                            .size_full()
                            .disabled(self.saving_exclusions)),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("cancel-exclusions")
                                .label(crate::i18n::tr("取消", "Cancel"))
                                .disabled(self.saving_exclusions)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.editing_exclusions = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("save-exclusions")
                                .label(crate::i18n::tr("保存", "Save"))
                                .disabled(self.saving_exclusions)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let mut programs: Vec<_> = this
                                        .exclusion_editor
                                        .read(cx)
                                        .value()
                                        .lines()
                                        .map(str::trim)
                                        .filter(|line| !line.is_empty())
                                        .map(str::to_lowercase)
                                        .collect();
                                    programs.sort_unstable();
                                    programs.dedup();
                                    match this.commands.try_send(Command::SetExclusions(programs)) {
                                        Ok(()) => this.saving_exclusions = true,
                                        Err(error) => this.error = Some(error.to_string()),
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .when_some(self.error.clone(), |panel, error| {
                    panel.child(div().text_sm().child(error))
                });
        }
        let (merging_selection, has_selected, collection, paste_error) = {
            let selected = self
                .entries
                .selected
                .and_then(|index| self.entries.entry(index))
                .is_some();
            (
                self.entries.merge_selection.clone(),
                selected,
                self.entries.collection,
                self.entries.paste_error.clone(),
            )
        };
        let probe = self.probe;
        let panel = cx.weak_entity();
        let for_launcher = app::clipboard_over_launcher(cx);
        let show_win_v = self.win_v.is_some()
            && (self.win_v_state.restoring
                || app::host_settings(cx).module_enabled(crate::settings::ModuleId::Clipboard));
        let win_v_state = self.win_v_state;
        let win_v_registered = self.win_v_registered;
        let merging_active = merging_selection.is_some();
        let is_merging = self.merging;
        let changing_win_v = self.changing_win_v;
        let (background, border, group_box, muted) = {
            let t = cx.theme();
            (t.background, t.border, t.group_box, t.muted_foreground)
        };
        let filters = [
            (CollectionFilter::History, "All", tr("全部", "All")),
            (CollectionFilter::Favorites, "Favorites", tr("收藏", "Fav")),
            (CollectionFilter::Text, "Text", tr("文本", "Text")),
            (CollectionFilter::Images, "Images", tr("图片", "Img")),
            (CollectionFilter::Files, "Files", tr("文件", "Files")),
            (CollectionFilter::Pinned, "Pinned", tr("已固定", "Pin")),
        ];
        div()
            .id("clipboard-panel")
            .size_full()
            .bg(background)
            .flex()
            .flex_col()
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                let modifiers = key.modifiers;
                if key.key == "enter"
                    && modifiers.shift
                    && !modifiers.control
                    && !modifiers.alt
                    && !modifiers.platform
                {
                    this.entries.cancel_paste();
                    if let Some(index) = this.entries.selected
                        && this.entries.is_fold_row(index)
                    {
                        this.confirm_selected(false, window, cx);
                    } else if app::clipboard_over_launcher(cx) {
                        this.entries.request_paste(true, window, cx);
                        cx.notify();
                    } else {
                        this.entries.paste_on_release =
                            this.entries.selected_id().map(|id| (id, true));
                        cx.notify();
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .on_modifiers_changed(
                cx.listener(|this, event: &ModifiersChangedEvent, window, cx| {
                    if event.modifiers == Modifiers::default()
                        && let Some((id, plain_only)) = this.entries.paste_on_release.take()
                        && this.entries.selected_id() == Some(id)
                    {
                        this.entries.request_paste(plain_only, window, cx);
                        cx.notify();
                    }
                }),
            )
            .child(
                div()
                    .pt(px(12.))
                    .pb(px(8.))
                    .px(px(12.))
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .cursor_move()
                            .window_control_area(WindowControlArea::Drag),
                    )
                    .child(
                        div()
                            .occlude()
                            .capture_any_mouse_down(|event, window, cx| {
                                if event.button == MouseButton::Left {
                                    app::engage_clipboard(window, cx, false);
                                }
                            })
                            .child(
                                Input::new(&self.search)
                                    .accessibility_id("clipboard-search")
                                    .h(px(32.))
                                    .prefix(Icon::new(IconName::Search).size(px(15.)))
                                    .cleanable(true),
                            ),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .px(px(12.))
                    .pb(px(8.))
                    .children(filters.into_iter().map(|(filter, id, label)| {
                        let selected = filter == collection;
                        Button::new(ElementId::Name(format!("clipboard-kind-{id}").into()))
                            .flex_1()
                            .xsmall()
                            .h(px(26.))
                            .label(label)
                            .when(selected, |b| b.primary())
                            .when(!selected, |b| b.ghost())
                            .selected(selected)
                            .toggled(selected)
                            .tooltip(label)
                            .accessibility_label(label)
                            .on_click(cx.listener(move |view, _, window, cx| {
                                view.change_collection(filter, window, cx);
                            }))
                    })),
            )
            .when_some(merging_selection, |panel, selection| {
                let count = selection.len();
                panel.child(
                    div()
                        .h(px(34.))
                        .flex_shrink_0()
                        .px(px(12.))
                        .border_t_1()
                        .border_color(border)
                        .bg(group_box)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(crate::i18n::tr_format!(
                                    "已选 {} 条",
                                    "{} selected",
                                    count
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .child(
                                    Button::new("cancel-merge")
                                        .xsmall()
                                        .ghost()
                                        .label(crate::i18n::tr("取消", "Cancel"))
                                        .disabled(is_merging)
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.entries.merge_selection = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("merge-entries")
                                        .xsmall()
                                        .primary()
                                        .label(crate::i18n::tr("合并", "Merge"))
                                        .disabled(count < 2 || is_merging)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            match this
                                                .commands
                                                .try_send(Command::Merge(selection.clone()))
                                            {
                                                Ok(()) => this.merging = true,
                                                Err(error) => {
                                                    this.error = Some(error.to_string())
                                                }
                                            }
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
            })
            .child(
                div()
                    .id("history-list")
                    .flex_1()
                    .min_h_0()
                    .border_t_1()
                    .border_color(border)
                    .px(px(10.))
                    .pt(px(6.))
                    .child(if self.entries.rows.is_empty() {
                        div()
                            .size_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(Empty::new().header(
                                EmptyHeader::new().description(EmptyDescription::new().child(
                                    crate::i18n::tr("没有剪贴板条目", "No clipboard entries"),
                                )),
                            ))
                            .into_any_element()
                    } else {
                        list(self.list_state.clone(), cx.processor(Self::render_row))
                            .size_full()
                            .into_any_element()
                    }),
            )
            .child(
                div()
                    .h(px(36.))
                    .flex_shrink_0()
                    .bg(group_box)
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_t_1()
                    .border_color(border)
                    .px(px(12.))
                    .child(
                        div()
                            .id("clipboard-key-hints")
                            .flex()
                            .flex_wrap()
                            .gap_2()
                            .text_xs()
                            .text_color(muted)
                            .when(for_launcher, |bar| {
                                bar.role(Role::Group).aria_label(if has_selected {
                                    crate::i18n::tr(
                                        "按 Enter 填入启动器，按 Esc 返回启动器。",
                                        "Enter to fill launcher. Escape to return to launcher.",
                                    )
                                } else {
                                    crate::i18n::tr(
                                        "按 Esc 返回启动器。",
                                        "Escape to return to launcher.",
                                    )
                                })
                            })
                            .when(has_selected, |bar| {
                                if for_launcher {
                                    bar.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .child(Kbd::label("Enter"))
                                            .child(crate::i18n::tr("填充启动器", "Fill launcher")),
                                    )
                                } else {
                                    bar.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .child(Kbd::label("Enter"))
                                            .child(crate::i18n::tr("粘贴", "Paste")),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .child(Kbd::label("Shift+Enter"))
                                            .child(crate::i18n::tr("纯文本", "Plain text")),
                                    )
                                }
                            })
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.))
                                    .child(Kbd::label("Esc"))
                                    .child(if for_launcher {
                                        crate::i18n::tr("返回启动器", "Back to launcher")
                                    } else {
                                        crate::i18n::tr("返回", "Back")
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .flex_shrink_0()
                            .child(
                                Button::new("clipboard-actions")
                                    .icon(IconName::Ellipsis)
                                    .ghost()
                                    .xsmall()
                                    .tooltip(crate::i18n::tr("更多选项", "More options"))
                                    .accessibility_label(crate::i18n::tr(
                                        "更多选项",
                                        "More options",
                                    ))
                                    .dropdown_menu(move |menu, _, _| {
                                        let mut menu = menu
                                            .item(
                                                PopupMenuItem::new(if merging_active {
                                                    crate::i18n::tr(
                                                        "取消多选合并",
                                                        "Cancel merge selection",
                                                    )
                                                } else {
                                                    crate::i18n::tr(
                                                        "多选合并条目",
                                                        "Select entries to merge",
                                                    )
                                                })
                                                .icon(Icon::new(IconName::ListChecks))
                                                .disabled(is_merging)
                                                .on_click({
                                                    let panel = panel.clone();
                                                    move |_, _, cx| {
                                                        let _ = panel.update(cx, |this, cx| {
                                                            this.entries.cancel_paste();
                                                            this.entries.merge_selection = this
                                                                .entries
                                                                .merge_selection
                                                                .is_none()
                                                                .then(Vec::new);
                                                            cx.notify();
                                                        });
                                                    }
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(crate::i18n::tr(
                                                    "排除程序",
                                                    "Excluded programs",
                                                ))
                                                .icon(Icon::new(IconName::Shield))
                                                .on_click({
                                                    let panel = panel.clone();
                                                    move |_, window, cx| {
                                                        let _ = panel.update(cx, |this, cx| {
                                                            this.cancel_paste(cx);
                                                            let exclusions =
                                                                this.exclusions.join("\n");
                                                            this.exclusion_editor.update(
                                                                cx,
                                                                |editor, cx| {
                                                                    editor.set_value(
                                                                        exclusions, window, cx,
                                                                    );
                                                                    editor.focus(window, cx);
                                                                },
                                                            );
                                                            this.editing_exclusions = true;
                                                            cx.notify();
                                                        });
                                                    }
                                                }),
                                            );
                                        if show_win_v {
                                            let win_v_status = if win_v_state.restoring {
                                                crate::i18n::tr(
                                                    "Win+V：正在恢复系统快捷键",
                                                    "Win+V: restoring system shortcut",
                                                )
                                            } else if win_v_state.enabled {
                                                if win_v_registered {
                                                    crate::i18n::tr(
                                                        "Win+V：已接管并生效",
                                                        "Win+V: active",
                                                    )
                                                } else {
                                                    crate::i18n::tr(
                                                        "Win+V：需重启资源管理器生效",
                                                        "Win+V: restart Explorer to apply",
                                                    )
                                                }
                                            } else {
                                                crate::i18n::tr(
                                                    "Win+V：使用系统默认",
                                                    "Win+V: system default",
                                                )
                                            };
                                            menu = menu
                                                .separator()
                                                .item(PopupMenuItem::label(win_v_status));
                                            let actions = if win_v_state.restoring {
                                                vec![
                                                    (
                                                        crate::i18n::tr(
                                                            "重启资源管理器以恢复 Win+V",
                                                            "Restart Explorer to restore Win+V",
                                                        ),
                                                        win_v::Action::Restart,
                                                    ),
                                                    (
                                                        crate::i18n::tr(
                                                            "刷新 Win+V 状态",
                                                            "Refresh Win+V status",
                                                        ),
                                                        win_v::Action::Refresh,
                                                    ),
                                                ]
                                            } else if win_v_state.enabled {
                                                let history =
                                                    if win_v_state.system_history_disabled {
                                                        crate::i18n::tr(
                                                            "恢复 Windows 剪贴板历史",
                                                            "Restore Windows clipboard history",
                                                        )
                                                    } else {
                                                        crate::i18n::tr(
                                                            "禁用 Windows 剪贴板历史",
                                                            "Disable Windows clipboard history",
                                                        )
                                                    };
                                                vec![
                                                    (
                                                        crate::i18n::tr(
                                                            "恢复 Windows Win+V",
                                                            "Restore Windows Win+V",
                                                        ),
                                                        win_v::Action::Disable,
                                                    ),
                                                    (
                                                        history,
                                                        win_v::Action::SystemHistory(
                                                            !win_v_state.system_history_disabled,
                                                        ),
                                                    ),
                                                    (
                                                        crate::i18n::tr(
                                                            "重启资源管理器",
                                                            "Restart Explorer",
                                                        ),
                                                        win_v::Action::Restart,
                                                    ),
                                                    (
                                                        crate::i18n::tr(
                                                            "刷新 Win+V 状态",
                                                            "Refresh Win+V status",
                                                        ),
                                                        win_v::Action::Refresh,
                                                    ),
                                                ]
                                            } else {
                                                vec![(
                                                    crate::i18n::tr(
                                                        "使用 Win+V 打开 spark233",
                                                        "Open spark233 with Win+V",
                                                    ),
                                                    win_v::Action::Enable,
                                                )]
                                            };
                                            for (label, action) in actions {
                                                let panel = panel.clone();
                                                menu = menu.item(
                                                    PopupMenuItem::new(label)
                                                        .icon(Icon::new(IconName::Keyboard))
                                                        .disabled(changing_win_v)
                                                        .on_click(move |_, _, cx| {
                                                            let _ = panel.update(cx, |this, cx| {
                                                                this.configure_win_v(action, cx);
                                                            });
                                                        }),
                                                );
                                            }
                                        }
                                        menu
                                    }),
                            )
                            .child(
                                Button::new("close")
                                    .icon(IconName::X)
                                    .ghost()
                                    .xsmall()
                                    .tooltip(crate::i18n::tr("关闭", "Close"))
                                    .accessibility_label(crate::i18n::tr("关闭", "Close"))
                                    .on_click(cx.listener(move |view, _, window, cx| {
                                        view.cancel_paste(cx);
                                        if probe {
                                            app::close_probe(window, cx);
                                        } else {
                                            app::dismiss(window, cx, true);
                                        }
                                    })),
                            ),
                    ),
            )
            .when_some(self.error.clone().or(paste_error), |panel, error| {
                panel.child(div().px_3().pb_1().text_xs().child(error))
            })
            .when_some(self.win_v_error.clone(), |panel, error| {
                panel.child(div().px_3().pb_1().text_xs().child(error))
            })
    }
}

fn parse_clip_color(text: &str) -> Option<Hsla> {
    let hex = text.trim().strip_prefix('#')?;
    let rgba_value = match hex.len() {
        3 => {
            let mut value = 0u32;
            for ch in hex.chars() {
                let nibble = ch.to_digit(16)?;
                value = (value << 8) | (nibble << 4) | nibble;
            }
            (value << 8) | 0xff
        }
        6 => (u32::from_str_radix(hex, 16).ok()? << 8) | 0xff,
        8 => u32::from_str_radix(hex, 16).ok()?,
        _ => return None,
    };
    Some(Hsla::from(rgba(rgba_value)))
}

fn looks_like_code(text: &str) -> bool {
    let trimmed = text.trim();
    trimmed.contains('\n')
        && (trimmed.contains('{')
            || trimmed.contains("=>")
            || trimmed.contains("fn ")
            || trimmed.contains("function ")
            || trimmed.contains("import ")
            || trimmed.contains("const ")
            || trimmed.contains("let ")
            || trimmed.contains("</"))
}
