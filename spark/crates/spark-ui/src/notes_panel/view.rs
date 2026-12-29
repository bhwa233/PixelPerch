//! The notes library, version reader and anchored reminder editor.
use super::*;
use crate::{app::perch, i18n::tr};
use chrono::{Datelike, Local, NaiveDateTime, TimeDelta};
use gpui_kit::component::Icon;
use std::collections::BTreeSet;

fn time_label(stamp: i64) -> String {
    let Some(time) = chrono::DateTime::from_timestamp(stamp, 0) else {
        return String::new();
    };
    let local = time.with_timezone(&Local);
    let today = Local::now().date_naive();
    if local.date_naive() == today {
        local.format("%H:%M").to_string()
    } else if Some(local.date_naive()) == today.pred_opt() {
        tr("昨天", "Yesterday").into()
    } else {
        local.format("%m-%d").to_string()
    }
}

fn next_monday(now: NaiveDateTime) -> Option<NaiveDateTime> {
    let days = 7 - now.weekday().num_days_from_monday();
    now.date()
        .checked_add_signed(TimeDelta::days(i64::from(days)))?
        .and_hms_opt(9, 0, 0)
}

fn note_matches(
    n: &Note,
    scope: Scope,
    desktop: &BTreeSet<i64>,
    category: Option<&str>,
    query: &str,
) -> bool {
    let d = &n.draft;
    (match scope {
        Scope::All => true,
        Scope::Desktop => desktop.contains(&n.id),
        Scope::Reminders => n.reminder.is_some(),
    }) && category.is_none_or(|v| v == d.category)
        && (query.is_empty()
            || [&d.title, &d.body, &d.category]
                .iter()
                .any(|s| s.to_lowercase().contains(query)))
}

impl NotesPanel {
    fn caption(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        app::chrome::window_caption_controls("notes-win", window, true).child(
            Button::new("close")
                .icon(IconName::X)
                .small()
                .ghost()
                .accessibility_label(tr("关闭便签", "Close notes"))
                .on_click(cx.listener(|v, _, w, cx| v.request_close(w, cx))),
        )
    }

    fn history(&self, versions: &[Version], window: &Window, cx: &mut Context<Self>) -> Div {
        let g = perch::glass(cx);
        let selected = self.preview.and_then(|index| versions.get(index));
        let current_time = self
            .notes
            .iter()
            .find(|note| Some(note.id) == self.id)
            .and_then(|note| chrono::DateTime::from_timestamp(note.updated, 0))
            .map(|date| {
                date.with_timezone(&Local)
                    .format("%Y-%m-%d %H:%M:%S")
                    .to_string()
            })
            .unwrap_or_default();
        let current = format!("{} · {}", current_time, tr("当前", "Current"));
        let (title, body, saved) = selected
            .map_or((&self.saved.title, &self.saved.body, &current), |version| {
                (&version.title, &version.body, &version.saved)
            });
        let narrow = window.viewport_size().width < px(800.);
        let timeline = std::iter::once((None, current.clone())).chain(
            versions
                .iter()
                .enumerate()
                .map(|(i, v)| (Some(i), v.saved.clone())),
        );
        let restore = self.id.zip(selected.map(|v| v.id));
        div()
            .size_full()
            .flex()
            .flex_col()
            .text_color(g.ink)
            .child(
                div()
                    .h(px(48.))
                    .px_3()
                    .flex()
                    .items_center()
                    .gap_2()
                    .border_b_1()
                    .border_color(g.line)
                    .child(
                        Button::new("back")
                            .ghost()
                            .icon(IconName::ChevronLeft)
                            .label(tr("返回", "Back"))
                            .disabled(self.busy)
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.versions = None;
                                cx.notify()
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .h_full()
                            .flex()
                            .items_center()
                            .window_control_area(WindowControlArea::Drag)
                            .font_semibold()
                            .text_size(px(16.))
                            .child(tr("版本历史", "Version history")),
                    )
                    .child(self.caption(window, cx)),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .child(
                        div()
                            .id("note-versions")
                            .w(px(if narrow { 191. } else { 260. }))
                            .flex_shrink_0()
                            .overflow_y_scroll()
                            .p_3()
                            .border_r_1()
                            .border_color(g.line)
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(timeline.enumerate().map(|(row, (index, label))| {
                                let active = index == self.preview;
                                div()
                                    .id(("version", row))
                                    .role(Role::Button)
                                    .aria_label(label.clone())
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .rounded(px(10.))
                                    .p_2()
                                    .text_size(px(14.))
                                    .cursor_pointer()
                                    .hover(|d| d.bg(g.hover))
                                    .when(active, |d| d.bg(g.selected))
                                    .child(perch::dot(if active { g.accent } else { g.line }))
                                    .child(div().min_w_0().flex_1().child(label))
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if !v.busy {
                                            v.preview = index;
                                            cx.notify()
                                        }
                                    }))
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .m(px(12.))
                            .px(px(if narrow { 14. } else { 24. }))
                            .py(px(16.))
                            .rounded(px(14.))
                            .bg(g.panel)
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .font_semibold()
                                            .text_size(px(20.))
                                            .child(title.clone()),
                                    )
                                    .when_some(restore, |d, (note, id)| {
                                        d.child(
                                            Button::new("restore-version")
                                                .ghost()
                                                .bg(g.chip)
                                                .h(px(32.))
                                                .rounded(px(9.))
                                                .label(tr("恢复此版本", "Restore version"))
                                                .disabled(self.busy)
                                                .on_click(cx.listener(move |v, _, _, cx| {
                                                    v.submit(
                                                        Command::Restore(note, id, v.saved.clone()),
                                                        cx,
                                                    )
                                                })),
                                        )
                                    }),
                            )
                            .child(div().text_size(px(12.)).text_color(g.muted).child(format!(
                                "{} · {}",
                                saved,
                                tr("只读", "Read only")
                            )))
                            .child(
                                div()
                                    .id("version-body")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .map(|d| {
                                        if perch::tasks::is_checklist(body) {
                                            d.child(perch::tasks::view(
                                                body,
                                                true,
                                                cx,
                                                |_, _, _| {},
                                            ))
                                        } else {
                                            d.children(body.lines().map(|line| {
                                                div()
                                                    .min_h(px(23.))
                                                    .text_size(px(15.))
                                                    .child(line.to_owned())
                                            }))
                                        }
                                    })
                                    .when(!self.attachments.is_empty(), |d| {
                                        d.child(
                                            div()
                                                .mt_4()
                                                .text_size(px(12.))
                                                .text_color(g.muted)
                                                .child(tr(
                                                    "当前附件不参与版本恢复",
                                                    "Current attachments are not versioned",
                                                )),
                                        )
                                        .child(self.images(false, cx))
                                    }),
                            )
                            .when(versions.is_empty(), |d| {
                                d.child(tr("没有历史版本", "No previous versions"))
                            })
                            .when_some(self.error.clone(), |d, e| {
                                d.child(div().text_color(cx.theme().danger).child(e))
                            }),
                    ),
            )
    }

    /// Never swap out a dirty edit when a search result changes.
    pub(super) fn select_visible(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy
            || self.saveable(&self.draft(cx))
            || self.versions.is_some()
            || self.id.is_some_and(|id| app::note_cards::editing(id, cx))
        {
            return;
        }
        let desktop = app::note_capsules::desktop_ids(cx);
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut visible = self.notes.iter().filter(|n| {
            note_matches(
                n,
                self.scope,
                &desktop,
                self.category_filter.as_deref(),
                &query,
            )
        });
        let first = visible.next();
        if first.is_some_and(|n| Some(n.id) == self.id) || visible.any(|n| Some(n.id) == self.id) {
            return;
        }
        self.load(first.cloned(), window, cx);
    }

    fn change_scope(
        &mut self,
        scope: Scope,
        category: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.folders_overlay = false;
        self.scope = scope;
        self.category_filter = category;
        self.show_category_editor = false;
        if self.deleted {
            self.submit(Command::List(false), cx);
        } else {
            self.select_visible(window, cx);
        }
        cx.notify();
    }

    fn folders(
        &self,
        desktop: &BTreeSet<i64>,
        disabled: bool,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let g = perch::glass(cx);
        let mut view = div()
            .id("note-folders")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap_1();
        for (i, (scope, title, count)) in [
            (Scope::All, tr("全部便签", "All notes"), self.notes.len()),
            (
                Scope::Desktop,
                tr("桌面便签", "Desktop notes"),
                self.notes
                    .iter()
                    .filter(|n| desktop.contains(&n.id))
                    .count(),
            ),
            (
                Scope::Reminders,
                tr("提醒", "Reminders"),
                self.notes.iter().filter(|n| n.reminder.is_some()).count(),
            ),
        ]
        .into_iter()
        .enumerate()
        {
            if self.deleted && scope != Scope::All {
                continue;
            }
            let active = !self.deleted && self.scope == scope && self.category_filter.is_none();
            view = view.child(
                div()
                    .id(("note-scope", i))
                    .rounded(px(10.))
                    .h(px(34.))
                    .px_2()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .text_size(px(14.))
                    .justify_between()
                    .cursor_pointer()
                    .hover(|d| d.bg(g.hover))
                    .when(active, |d| d.bg(g.selected))
                    .child(title)
                    .when(!self.deleted, |d| {
                        d.child(
                            div()
                                .text_size(px(12.))
                                .text_color(g.muted)
                                .child(count.to_string()),
                        )
                    })
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if !disabled {
                            v.change_scope(scope, None, w, cx)
                        }
                    })),
            );
        }
        if !self.deleted {
            let categories = self
                .notes
                .iter()
                .map(|n| n.draft.category.clone())
                .collect::<BTreeSet<_>>();
            view = view.child(
                div()
                    .px_2()
                    .pt_4()
                    .pb_1()
                    .text_size(px(12.))
                    .text_color(g.muted)
                    .child(tr("分类", "Categories")),
            );
            for (i, category) in categories.into_iter().enumerate() {
                let active = self.category_filter.as_ref() == Some(&category);
                let name = if category.is_empty() {
                    tr("未分类", "Uncategorized").to_string()
                } else {
                    category.clone()
                };
                view = view.child(
                    div()
                        .id(("note-folder", i))
                        .h(px(32.))
                        .flex_shrink_0()
                        .px_2()
                        .rounded(px(10.))
                        .flex()
                        .gap_2()
                        .items_center()
                        .cursor_pointer()
                        .text_size(px(14.))
                        .hover(|d| d.bg(g.hover))
                        .when(active, |d| d.bg(g.selected))
                        .child(perch::dot(perch::category_color(&category, cx)))
                        .child(div().truncate().flex_1().min_w_0().child(name))
                        .on_click(cx.listener(move |v, _, w, cx| {
                            if !disabled {
                                v.change_scope(Scope::All, Some(category.clone()), w, cx)
                            }
                        })),
                );
            }
        }
        view
    }

    fn list(&self, desktop: &BTreeSet<i64>, cx: &mut Context<Self>) -> Stateful<Div> {
        let g = perch::glass(cx);
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut list = div()
            .id("notes-list")
            .flex()
            .flex_col()
            .gap_1()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .pt_1();
        let mut count = 0;
        for n in self.notes.iter().filter(|n| {
            note_matches(
                n,
                self.scope,
                desktop,
                self.category_filter.as_deref(),
                &query,
            )
        }) {
            count += 1;
            let id = n.id;
            let active = self.id == Some(id);
            let title = if n.draft.title.trim().is_empty() {
                tr("无标题", "Untitled").to_owned()
            } else {
                n.draft.title.clone()
            };
            let summary = n
                .draft
                .body
                .lines()
                .find(|l| !l.trim().is_empty())
                .unwrap_or("")
                .trim()
                .chars()
                .take(96)
                .collect::<String>();
            list = list.child(
                div()
                    .id(("note", id as usize))
                    .role(Role::Button)
                    .aria_label(title.clone())
                    .flex()
                    .flex_col()
                    .gap_1()
                    .p_2()
                    .flex_shrink_0()
                    .rounded(px(12.))
                    .cursor_pointer()
                    .hover(|d| d.bg(g.hover))
                    .when(active, |d| d.bg(g.selected))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(14.))
                                    .font_semibold()
                                    .truncate()
                                    .flex_1()
                                    .min_w_0()
                                    .child(title),
                            )
                            .when(n.reminder.is_some(), |d| {
                                d.child(
                                    Icon::new(IconName::Bell).size(px(12.)).text_color(g.accent),
                                )
                            })
                            .child(
                                div()
                                    .text_size(px(12.))
                                    .text_color(g.muted)
                                    .child(time_label(n.updated)),
                            ),
                    )
                    .child(
                        div()
                            .truncate()
                            .h(px(17.))
                            .text_size(px(12.))
                            .text_color(g.muted)
                            .child(summary),
                    )
                    .on_click(cx.listener(move |v, _, w, cx| {
                        if active {
                            return;
                        }
                        if v.deleted {
                            if !v.busy {
                                let n = v.notes.iter().find(|n| n.id == id).cloned();
                                v.load(n, w, cx);
                            }
                        } else {
                            v.open_note(id, w, cx);
                        }
                    })),
            );
        }
        if count == 0 {
            list = list.child(
                div()
                    .m_3()
                    .text_color(g.muted)
                    .text_size(px(14.))
                    .child(tr("暂无便签", "No matching notes")),
            );
        }
        list
    }

    fn toggle_reminder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.choosing_reminder = !self.choosing_reminder;
        self.reminder_error = None;
        if self.choosing_reminder {
            let now = Local::now();
            let due = self
                .reminder
                .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
                .map(|d| d.with_timezone(&Local))
                .filter(|d| *d > now)
                .unwrap_or(now + TimeDelta::hours(1));
            self.reminder_date.update(cx, |s, cx| {
                s.set_value(due.format("%Y-%m-%d").to_string(), window, cx)
            });
            self.reminder_time.update(cx, |s, cx| {
                s.set_value(due.format("%H:%M").to_string(), window, cx)
            });
            self.custom_reminder
                .update(cx, |s, cx| s.set_value("", window, cx));
        }
        cx.notify();
    }

    fn confirm_reminder(&mut self, cx: &mut Context<Self>) {
        let now = chrono::Utc::now().timestamp();
        let minutes = self.custom_reminder.read(cx).value();
        let timestamp = if minutes.trim().is_empty() {
            let date = self.reminder_date.read(cx).value();
            let time = self.reminder_time.read(cx).value();
            NaiveDateTime::parse_from_str(
                &format!("{} {}", date.trim(), time.trim()),
                "%Y-%m-%d %H:%M",
            )
            .ok()
            .and_then(|t| t.and_local_timezone(Local).single())
            .map(|t| t.timestamp())
        } else {
            minutes
                .trim()
                .parse::<i64>()
                .ok()
                .filter(|m| (1..=525600).contains(m))
                .map(|m| now + m * 60)
        };
        if let Some(due) = timestamp.filter(|t| *t > now) {
            self.set_reminder(Some(due), cx);
        } else {
            self.reminder_error = Some(
                if minutes.trim().is_empty() {
                    tr("请输入有效的未来时间", "Enter a valid future time")
                } else {
                    tr("请输入 1 至 525600 分钟", "Enter 1 to 525600 minutes")
                }
                .to_owned(),
            );
            cx.notify();
        }
    }

    fn reminder_popup(&self, window: &Window, cx: &mut Context<Self>) -> Stateful<Div> {
        let g = perch::glass(cx);
        let now = Local::now();
        let t = now.naive_local();
        let presets = [
            (
                tr("一小时后", "In an hour"),
                Some((now + TimeDelta::hours(1)).timestamp()),
                IconName::Clock,
            ),
            (
                tr("明天上午", "Tomorrow morning"),
                app::note_reminders::next_local_preset(t, false),
                IconName::Sun,
            ),
            (
                tr("下周一", "Next Monday"),
                next_monday(t)
                    .and_then(|t| t.and_local_timezone(Local).earliest())
                    .map(|t| t.timestamp()),
                IconName::Calendar,
            ),
        ];
        let manager = cx.weak_entity();
        let mut pop = div()
            .id("reminder-popup")
            .absolute()
            .top(px(49.))
            .right(px(100.))
            .w(px(316.))
            .max_h((window.viewport_size().height - px(62.)).max(px(220.)))
            .overflow_y_scroll()
            .occlude()
            .border_1()
            .border_color(g.line)
            .rounded(px(16.))
            .bg(g.popup)
            .shadow_lg()
            .p(px(15.))
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_shrink_0()
                    .child(
                        div()
                            .font_semibold()
                            .text_size(px(16.))
                            .child(tr("设置提醒", "Reminder")),
                    )
                    .child(
                        Button::new("other-times")
                            .ghost()
                            .small()
                            .icon(IconName::Ellipsis)
                            .accessibility_label(tr("更多时间", "More times"))
                            .dropdown_menu(move |mut m, _, _| {
                                for minutes in [10, 15, 30, 180] {
                                    let panel = manager.clone();
                                    let title = crate::i18n::tr_format!(
                                        "{minutes} 分钟后",
                                        "In {minutes} minutes"
                                    );
                                    m = m.item(PopupMenuItem::new(title).on_click(
                                        move |_, _, cx| {
                                            let _ = panel.update(cx, |v, cx| {
                                                v.set_reminder(
                                                    Some(
                                                        chrono::Utc::now().timestamp()
                                                            + minutes * 60,
                                                    ),
                                                    cx,
                                                )
                                            });
                                        },
                                    ));
                                }
                                let panel = manager.clone();
                                m.item(
                                    PopupMenuItem::new(tr("明天晚上", "Tomorrow evening"))
                                        .on_click(move |_, _, cx| {
                                            if let Some(t) = app::note_reminders::next_local_preset(
                                                Local::now().naive_local(),
                                                true,
                                            ) {
                                                let _ = panel.update(cx, |v, cx| {
                                                    v.set_reminder(Some(t), cx)
                                                });
                                            }
                                        }),
                                )
                            }),
                    ),
            );
        for (i, (label, due, icon)) in presets.into_iter().enumerate() {
            let Some(stamp) = due else { continue };
            let clock = chrono::DateTime::from_timestamp(stamp, 0)
                .map(|t| t.with_timezone(&Local).format("%H:%M").to_string())
                .unwrap_or_default();
            pop = pop.child(
                div()
                    .id(("remind-at", i))
                    .px_2()
                    .h(px(32.))
                    .flex_shrink_0()
                    .rounded(px(9.))
                    .cursor_pointer()
                    .hover(|d| d.bg(g.selected))
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(14.))
                    .child(Icon::new(icon).size(px(15.)).text_color(g.accent))
                    .child(div().flex_1().child(label))
                    .child(div().text_size(px(12.)).text_color(g.muted).child(clock))
                    .on_click(cx.listener(move |v, _, _, cx| v.set_reminder(Some(stamp), cx))),
            );
        }
        pop.child(
            div()
                .flex_shrink_0()
                .pt_2()
                .border_t_1()
                .border_color(g.line)
                .flex()
                .gap_2()
                .child(div().flex_1().min_w_0().child(crate::field_style::hover(
                    &self.reminder_date,
                    Input::new(&self.reminder_date),
                )))
                .child(div().w(px(92.)).child(crate::field_style::hover(
                    &self.reminder_time,
                    Input::new(&self.reminder_time),
                ))),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(12.))
                .text_color(g.muted)
                .child(tr("或延迟（分钟）", "Or delay (min)"))
                .child(div().flex_1().min_w_0().child(crate::field_style::hover(
                    &self.custom_reminder,
                    Input::new(&self.custom_reminder).small().cleanable(true),
                ))),
        )
        .when_some(self.reminder_error.clone(), |d, msg| {
            d.child(
                div()
                    .text_color(cx.theme().danger)
                    .text_size(px(12.))
                    .child(msg),
            )
        })
        .child(
            div()
                .flex_shrink_0()
                .mt_1()
                .flex()
                .justify_end()
                .gap_1()
                .when(self.reminder.is_some(), |d| {
                    d.child(
                        Button::new("clear-due")
                            .ghost()
                            .h(px(32.))
                            .rounded(px(9.))
                            .label(tr("清除", "Clear"))
                            .on_click(cx.listener(|v, _, _, cx| v.set_reminder(None, cx))),
                    )
                })
                .child(
                    Button::new("cancel-due")
                        .h(px(32.))
                        .rounded(px(9.))
                        .ghost()
                        .label(tr("取消", "Cancel"))
                        .on_click(cx.listener(|v, _, _, cx| {
                            v.choosing_reminder = false;
                            cx.notify()
                        })),
                )
                .child(
                    Button::new("apply-due")
                        .h(px(32.))
                        .rounded(px(9.))
                        .primary()
                        .label(tr("设置提醒", "Set reminder"))
                        .on_click(cx.listener(|v, _, _, cx| v.confirm_reminder(cx))),
                ),
        )
    }

    fn pin(&mut self, cx: &mut Context<Self>) {
        let Some(id) = self.id else { return };
        let note = Note {
            id,
            draft: self.saved.clone(),
            ..Default::default()
        };
        let body = self.body.clone();
        let commands = self.commands.clone();
        let manager = cx.weak_entity();
        cx.defer(move |cx| {
            if let Err(error) = app::note_cards::display(note, Some(body), None, commands, cx) {
                let _ = manager.update(cx, |v, cx| v.card_error(error, cx));
            }
        });
    }

    fn attach(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(id) = self.id else { return };
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(tr("添加图片", "Attach image").into()),
        });
        self.choose_document(
            async move {
                pick.await
                    .map_err(|e| e.to_string())?
                    .map(|p| {
                        p.and_then(|mut p| p.pop())
                            .map(|path| Command::AddAttachment(id, path))
                    })
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    fn import_text(&mut self, window: &Window, cx: &mut Context<Self>) {
        let pick = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr("导入 TXT", "Import TXT").into()),
        });
        self.choose_document(
            async move {
                pick.await
                    .map_err(|e| e.to_string())?
                    .map(|paths| paths.map(Command::Import))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    fn export_text(&mut self, window: &Window, cx: &mut Context<Self>) {
        let body = self.saved.body.clone();
        let suggestion = crate::notes::suggested_file_name(&self.saved.title, &body);
        let pick = cx.prompt_for_new_path(Path::new(""), Some(&suggestion));
        self.choose_document(
            async move {
                pick.await
                    .map_err(|e| e.to_string())?
                    .map(|path| path.map(|path| Command::Export(path, body)))
                    .map_err(|e| e.to_string())
            },
            window,
            cx,
        );
    }

    fn more(&self, dirty: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let mut commands = vec![];
        if !self.deleted && dirty {
            commands.push((tr("保存便签", "Save note"), "save"));
        }
        if !dirty {
            if !self.deleted {
                commands.push((tr("导入 TXT", "Import TXT"), "import"));
            }
            if self.id.is_some() {
                if !self.deleted {
                    commands.push((tr("版本历史", "Version history"), "history"));
                    commands.push((tr("另存为 TXT", "Save TXT as"), "export"));
                }
                commands.push((
                    if self.deleted {
                        tr("恢复便签", "Restore note")
                    } else {
                        tr("移至回收站", "Move to recycle bin")
                    },
                    "recycle",
                ));
            }
        }
        let manager = cx.weak_entity();
        Button::new("note-menu")
            .ghost()
            .size(px(30.))
            .icon(IconName::Ellipsis)
            .accessibility_label(tr("更多操作", "More actions"))
            .disabled(self.busy || commands.is_empty())
            .dropdown_menu(move |menu, _, _| {
                commands.iter().fold(menu, |m, &(label, cmd)| {
                    let panel = manager.clone();
                    m.item(PopupMenuItem::new(label).on_click(move |_, window, cx| {
                        let _ = panel.update(cx, |v, cx| {
                            if v.busy {
                                return;
                            }
                            if cmd == "save" {
                                v.save(true, cx);
                                return;
                            }
                            if v.saveable(&v.draft(cx)) {
                                return;
                            }
                            match (cmd, v.id) {
                                ("import", _) => v.import_text(window, cx),
                                ("export", Some(_)) => v.export_text(window, cx),
                                ("history", Some(id)) => v.submit(Command::History(id), cx),
                                ("recycle", Some(id)) => {
                                    v.submit(Command::Recycle(id, !v.deleted), cx)
                                }
                                _ => {}
                            }
                        });
                    }))
                })
            })
    }

    fn images(&self, editable: bool, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let single = self.attachments.len() == 1;
        let note_id = self.id;
        div()
            .id("note-attachments")
            .flex()
            .items_center()
            .gap_2()
            .w_full()
            .overflow_x_scroll()
            .children(self.attachments.iter().map(|att| {
                let a = att.clone();
                div()
                    .relative()
                    .rounded(px(12.))
                    .overflow_hidden()
                    .flex_shrink_0()
                    .when(single, |d| d.w_full())
                    .when(!single, |d| d.w(px(150.)))
                    .h(px(if !single {
                        96.
                    } else if self.versions.is_some() {
                        258.
                    } else {
                        176.
                    }))
                    .child(
                        img(a.path.clone())
                            .size_full()
                            .rounded(px(12.))
                            .object_fit(ObjectFit::Cover),
                    )
                    .when_some(note_id.filter(|_| editable), |d, id| {
                        d.child(
                            div().absolute().top_1().right_1().child(
                                Button::new(("rm-att", a.id as usize))
                                    .icon(IconName::X)
                                    .small()
                                    .tooltip(tr("移除附件", "Remove attachment"))
                                    .accessibility_label(tr("移除附件", "Remove attachment"))
                                    .on_click(cx.listener(move |v, _, _, cx| {
                                        if let Err(e) = v
                                            .commands
                                            .try_send(Command::RemoveAttachment(id, a.clone()))
                                        {
                                            v.card_error(e.to_string(), cx)
                                        }
                                    })),
                            ),
                        )
                    })
            }))
    }

    fn editor(&self, window: &Window, dirty: bool, pinned: bool, cx: &mut Context<Self>) -> Div {
        let g = perch::glass(cx);
        let on_card = self.id.is_some_and(|id| app::note_cards::editing(id, cx));
        let empty_filter = self.id.is_none()
            && !dirty
            && (self.deleted
                || !self.search.read(cx).value().is_empty()
                || self.scope != Scope::All);
        let read_only = self.deleted || (self.busy && !self.saving) || empty_filter;
        let disabled = read_only || dirty || self.id.is_none();
        let due = self
            .reminder
            .and_then(|t| chrono::DateTime::from_timestamp(t, 0))
            .map(|t| t.with_timezone(&Local).format("%m-%d %H:%M").to_string());
        let compact = window.viewport_size().height < px(500.);
        let mut toolbar = div()
            .h(px(49.))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .px_2()
            .child(
                div()
                    .h_full()
                    .flex_1()
                    .window_control_area(WindowControlArea::Drag),
            );
        if !self.deleted {
            toolbar = toolbar
                .child(
                    Button::new("pin-note")
                        .icon(IconName::Pin)
                        .ghost()
                        .size(px(30.))
                        .when(pinned, |b| b.text_color(g.accent))
                        .disabled(disabled)
                        .tooltip(tr("固定便签到桌面", "Pin note to desktop"))
                        .accessibility_label(tr("固定便签到桌面", "Pin note to desktop"))
                        .on_click(cx.listener(|v, _, _, cx| v.pin(cx))),
                )
                .child(
                    Button::new("note-reminder")
                        .icon(IconName::Bell)
                        .ghost()
                        .size(px(30.))
                        .when(due.is_some(), |b| b.text_color(g.accent))
                        .when(self.choosing_reminder, |b| b.bg(g.selected))
                        .tooltip(tr("便签提醒", "Note reminder"))
                        .accessibility_label(tr("便签提醒", "Note reminder"))
                        .disabled(disabled)
                        .on_click(cx.listener(|v, _, w, cx| v.toggle_reminder(w, cx))),
                )
                .child(
                    Button::new("attach-image")
                        .icon(IconName::Image)
                        .size(px(30.))
                        .ghost()
                        .tooltip(tr("为便签添加图片", "Attach image to note"))
                        .accessibility_label(tr("为便签添加图片", "Attach image to note"))
                        .disabled(disabled)
                        .on_click(cx.listener(|v, _, w, cx| v.attach(w, cx))),
                );
        }
        toolbar = toolbar
            .child(
                Button::new("markdown-preview")
                    .size(px(30.))
                    .ghost()
                    .icon(if self.markdown_preview {
                        IconName::Pencil
                    } else {
                        IconName::Eye
                    })
                    .tooltip(tr("切换 Markdown 预览", "Toggle Markdown preview"))
                    .accessibility_label(tr("切换 Markdown 预览", "Toggle Markdown preview"))
                    .disabled(on_card)
                    .on_click(cx.listener(|v, _, _, cx| {
                        v.markdown_preview = !v.markdown_preview;
                        cx.notify()
                    })),
            )
            .child(self.more(dirty, cx))
            .child(div().w(px(1.)).h(px(16.)).bg(g.line).mx_1())
            .child(self.caption(window, cx));
        if empty_filter {
            return div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .child(toolbar)
                .child(
                    div()
                        .flex_1()
                        .mx_3()
                        .mb_3()
                        .rounded(px(14.))
                        .bg(g.panel)
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .text_color(g.muted)
                        .child(Icon::new(IconName::StickyNote).size(px(28.)))
                        .child(tr("暂无便签", "No matching notes")),
                );
        }
        let category = self.category.read(cx).value();
        let content = self.body.read(cx).value();
        let checklist = self.markdown_preview && perch::tasks::is_checklist(&content);
        let inline_images = !on_card && self.markdown_preview && !self.attachments.is_empty();
        let owner = cx.weak_entity();
        let body = div()
            .id("note-body")
            .flex_1()
            .min_h(px(52.))
            .min_w_0()
            .when(!on_card && !self.markdown_preview, |d| {
                d.child(
                    Textarea::new(&self.body)
                        .appearance(false)
                        .text_size(px(15.))
                        .line_height(px(24.))
                        .size_full()
                        .disabled(read_only),
                )
            })
            .when(!on_card && checklist, |d| {
                d.child(
                    div()
                        .id(("checklist-body", self.id.unwrap_or_default() as usize))
                        .size_full()
                        .overflow_y_scroll()
                        .child(perch::tasks::view(
                            &content,
                            read_only,
                            cx,
                            move |i, w, cx| {
                                let _ = owner.update(cx, |v, cx| {
                                    if !v.deleted && perch::tasks::toggle(&v.body, i, w, cx) {
                                        v.schedule_autosave(cx)
                                    }
                                });
                            },
                        ))
                        .when(inline_images, |d| {
                            d.child(div().mt_4().child(self.images(!read_only, cx)))
                        }),
                )
            })
            .when(!on_card && self.markdown_preview && !checklist, |d| {
                d.child(
                    div()
                        .id(("note-md-preview", self.id.unwrap_or_default() as usize))
                        .size_full()
                        .overflow_y_scroll()
                        .child(TextView::markdown(
                            "note-md-content",
                            self.body.read(cx).value().to_string(),
                        ))
                        .when(inline_images, |d| {
                            d.child(div().mt_4().child(self.images(!read_only, cx)))
                        }),
                )
            })
            .when(on_card, |d| {
                d.flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .id("card-note-preview")
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .child(self.body.read(cx).value()),
                    )
                    .child(
                        Button::new("edit-note-here")
                            .small()
                            .label(tr("在此编辑", "Edit here"))
                            .on_click(cx.listener(|v, _, w, cx| {
                                if let Some(id) = v.id {
                                    app::note_cards::edit_in_manager(id, cx);
                                    v.body.update(cx, |body, cx| body.focus(w, cx));
                                    cx.notify();
                                }
                            })),
                    )
            });
        let mut pane = div()
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .mx(px(12.))
            .mb(px(12.))
            .bg(g.panel)
            .rounded(px(14.))
            .px(px(if window.viewport_size().width < px(820.) {
                14.
            } else {
                24.
            }))
            .py(px(if compact { 9. } else { 14. }))
            .gap_2()
            .child(
                Input::new(&self.title)
                    .appearance(false)
                    .large()
                    .text_size(px(20.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .disabled(read_only),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .text_color(g.muted)
                    .text_size(px(12.))
                    .flex_shrink_0()
                    .child(perch::dot(perch::category_color(&category, cx)))
                    .child(
                        div().min_w_0().flex_1().child(
                            Input::new(&self.category)
                                .small()
                                .appearance(false)
                                .disabled(read_only),
                        ),
                    )
                    .when_some(due, |d, due| {
                        d.child(Icon::new(IconName::Bell).size(px(13.)).text_color(g.accent))
                            .child(due)
                    }),
            )
            .child(body);
        if !inline_images && !self.attachments.is_empty() {
            pane = pane.child(
                div()
                    .max_h(px(if compact { 72. } else { 176. }))
                    .id("attachment-strip")
                    .overflow_y_scroll()
                    .child(self.images(!read_only, cx)),
            );
        }
        if let Some(msg) = self.error.as_ref().or(self.status.as_ref()) {
            pane = pane.child(
                div()
                    .id("note-feedback")
                    .role(Role::Status)
                    .max_h(px(54.))
                    .overflow_y_scroll()
                    .text_size(px(12.))
                    .text_color(if self.error.is_some() {
                        cx.theme().danger
                    } else {
                        g.muted
                    })
                    .child(msg.clone()),
            );
        }
        let saved = if self.deleted {
            tr("回收站 · 只读", "Trash · Read only")
        } else if self.saving {
            tr("正在保存…", "Saving…")
        } else if dirty {
            tr("未保存更改", "Unsaved changes")
        } else if self.id.is_some() {
            tr("已自动保存", "Saved automatically")
        } else {
            tr("新建便签", "New note")
        };
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .child(toolbar)
            .child(pane.child(div().text_size(px(12.)).text_color(g.muted).child(saved)))
    }

    fn library_actions(&self, disabled: bool, cx: &mut Context<Self>) -> Div {
        let managed = self
            .category_filter
            .as_ref()
            .filter(|v| !v.is_empty())
            .cloned();
        div().flex_shrink_0().when_some(managed, |sidebar, name| {
            sidebar.child(if self.show_category_editor {
                div()
                    .flex()
                    .items_center()
                    .child(div().flex_1().min_w_0().child(crate::field_style::hover(
                        &self.rename_category,
                        Input::new(&self.rename_category).small().disabled(disabled),
                    )))
                    .child(
                        Button::new("apply-category-name")
                            .ghost()
                            .small()
                            .icon(IconName::Check)
                            .disabled(disabled)
                            .accessibility_label(tr("保存分类名称", "Save category name"))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                let updated = v.rename_category.read(cx).value().trim().to_owned();
                                if !updated.is_empty() {
                                    v.submit(
                                        Command::Category(name.clone(), updated, v.deleted),
                                        cx,
                                    );
                                }
                            })),
                    )
                    .child(
                        Button::new("cancel-category-name")
                            .small()
                            .ghost()
                            .icon(IconName::X)
                            .accessibility_label(tr("取消重命名", "Cancel rename"))
                            .on_click(cx.listener(|v, _, _, cx| {
                                v.show_category_editor = false;
                                cx.notify()
                            })),
                    )
            } else {
                let remove = name.clone();
                div()
                    .flex()
                    .gap_1()
                    .child(
                        Button::new("rename-category")
                            .small()
                            .ghost()
                            .icon(IconName::Pencil)
                            .disabled(disabled)
                            .tooltip(tr("重命名分类", "Rename category"))
                            .accessibility_label(tr("重命名分类", "Rename category"))
                            .on_click(cx.listener(move |v, _, w, cx| {
                                v.rename_category.update(cx, |field, cx| {
                                    field.set_value(name.clone(), w, cx);
                                    field.focus(w, cx)
                                });
                                v.show_category_editor = true;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("remove-category")
                            .small()
                            .ghost()
                            .icon(IconName::X)
                            .disabled(disabled)
                            .tooltip(tr("从便签中移除分类", "Remove category from its notes"))
                            .accessibility_label(tr("移除分类", "Remove category"))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                v.submit(
                                    Command::Category(remove.clone(), String::new(), v.deleted),
                                    cx,
                                )
                            })),
                    )
            })
        })
    }
}

impl Render for NotesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let g = perch::glass(cx);
        if let Some(versions) = &self.versions {
            return self.history(versions, window, cx);
        }
        crate::i18n::refresh_placeholder!(self.title, tr("标题", "Title"), window, cx);
        crate::i18n::refresh_placeholder!(self.body, tr("便签", "Note"), window, cx);
        crate::i18n::refresh_placeholder!(self.category, tr("分类", "Category"), window, cx);
        crate::i18n::refresh_placeholder!(self.search, tr("搜索便签", "Search notes"), window, cx);
        crate::i18n::refresh_placeholder!(
            self.rename_category,
            tr("分类名称", "Category name"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(self.custom_reminder, tr("分钟", "Minutes"), window, cx);
        let dirty = self.saveable(&self.draft(cx));
        let disabled = self.busy || dirty;
        let desktop = app::note_capsules::desktop_ids(cx);
        let pinned = self.id.is_some_and(|id| desktop.contains(&id));
        let narrow = window.viewport_size().width < px(820.);
        let folded = self.collapse_sidebar;
        let sidebar = div()
            .w(px(180.))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .px_3()
            .pb_3()
            .border_r_1()
            .border_color(g.line)
            .child(
                div()
                    .h(px(49.))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .font_semibold()
                    .window_control_area(WindowControlArea::Drag)
                    .child(
                        Icon::new(IconName::StickyNote)
                            .size(px(17.))
                            .text_color(g.accent),
                    )
                    .child(tr("便签", "Notes")),
            )
            .child(self.folders(&desktop, disabled, cx))
            .child(self.library_actions(disabled, cx))
            .child(
                div().pt_2().border_t_1().border_color(g.line).child(
                    Button::new("switch")
                        .icon(if self.deleted {
                            IconName::ArrowLeft
                        } else {
                            IconName::Trash
                        })
                        .label(if self.deleted {
                            tr("返回便签", "Back to notes")
                        } else {
                            tr("回收站", "Recycle bin")
                        })
                        .ghost()
                        .small()
                        .disabled(disabled)
                        .on_click(
                            cx.listener(|v, _, _, cx| v.submit(Command::List(!v.deleted), cx)),
                        ),
                ),
            );
        let list = div()
            .flex_shrink_0()
            .w(px(if narrow { 214. } else { 280. }))
            .flex()
            .flex_col()
            .px_2()
            .border_r_1()
            .border_color(g.line)
            .child(
                div()
                    .h(px(49.))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new("folders")
                            .ghost()
                            .small()
                            .icon(IconName::PanelLeft)
                            .tooltip(tr("切换分类栏", "Toggle folders"))
                            .accessibility_label(tr("切换分类栏", "Toggle folders"))
                            .on_click(cx.listener(move |v, _, _, cx| {
                                if narrow {
                                    v.folders_overlay = !v.folders_overlay
                                } else {
                                    v.collapse_sidebar = !v.collapse_sidebar
                                }
                                cx.notify()
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(perch::search(&self.search, cx)),
                    )
                    .child(
                        Button::new("new")
                            .small()
                            .ghost()
                            .icon(IconName::Plus)
                            .text_color(g.accent)
                            .tooltip(tr("新建便签", "New note"))
                            .accessibility_label(tr("新建便签", "New note"))
                            .disabled(self.deleted)
                            .on_click(cx.listener(|v, _, w, cx| v.new_note(w, cx))),
                    ),
            )
            .child(self.list(&desktop, cx));
        let mut root = crate::ui::form_with_tab_navigation()
            .relative()
            .size_full()
            .flex()
            .text_color(g.ink)
            .rounded(px(20.))
            .overflow_hidden();
        let mut sidebar = Some(sidebar);
        if !narrow && !folded {
            root = root.child(sidebar.take().unwrap());
        }
        root = root
            .child(list)
            .child(self.editor(window, dirty, pinned, cx));
        if narrow && self.folders_overlay {
            root = root
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(rgba(0x00000030))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|v, _, _, cx| {
                                v.folders_overlay = false;
                                cx.notify()
                            }),
                        ),
                )
                .child(
                    sidebar
                        .unwrap()
                        .bg(g.popup)
                        .absolute()
                        .left_0()
                        .top_0()
                        .bottom_0()
                        .occlude(),
                );
        }
        if self.choosing_reminder {
            root = root
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .occlude()
                        .bg(rgba(0x00000028))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|v, _, _, cx| {
                                v.choosing_reminder = false;
                                cx.notify()
                            }),
                        ),
                )
                .child(self.reminder_popup(window, cx))
                .capture_key_down(cx.listener(|v, event: &KeyDownEvent, w, cx| {
                    if event.keystroke.key == "escape" {
                        v.choosing_reminder = false;
                        cx.notify();
                        w.prevent_default();
                        cx.stop_propagation();
                    }
                }));
        }
        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    #[test]
    fn monday_preset_advances_across_year_boundary() {
        let now = chrono::NaiveDate::from_ymd_opt(2026, 12, 28)
            .unwrap()
            .and_hms_opt(10, 0, 0)
            .unwrap();
        assert_eq!(next_monday(now).unwrap().to_string(), "2027-01-04 09:00:00");
    }

    #[test]
    fn filters_use_real_membership_and_reminder_state() {
        let mut n = Note {
            id: 7,
            ..Default::default()
        };
        n.draft.body = "Meet at the station".into();
        let ids = BTreeSet::from([7]);
        assert!(note_matches(&n, Scope::Desktop, &ids, None, "meet"));
        assert!(!note_matches(&n, Scope::Reminders, &ids, None, ""));
        n.reminder = Some(100);
        assert!(note_matches(&n, Scope::Reminders, &ids, None, "station"));
        assert!(!note_matches(&n, Scope::Reminders, &ids, Some("Work"), ""));
    }
}
