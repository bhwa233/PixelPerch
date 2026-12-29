use super::{Mode, WindowHost};
use crate::notes::{self, Reminder};
use gpui_kit::assets::IconName;
use gpui_kit::base::Disableable;
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{ActiveTheme, Icon};
use gpui_kit::prelude::*;
use gpui_kit::*;

#[derive(Default)]
struct Scheduler {
    wait: Option<Task<()>>,
    popup: Option<(AnyWindowHandle, WeakEntity<Popup>)>,
}

impl Global for Scheduler {}

pub(super) fn install(notes: AnyWindowHandle, cx: &mut App) -> Result<(), String> {
    cx.set_global(Scheduler::default());
    let events = notes
        .update(cx, |_, window, _| crate::platform::power::listen(window))
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    let listener = cx.spawn(async move |cx| {
        while events.recv().await.is_ok() {
            cx.update(reschedule);
        }
    });
    WindowHost::hold(notes, listener, cx);
    reschedule(cx);
    Ok(())
}

pub(crate) fn reschedule(cx: &mut App) {
    let read = cx.background_spawn(async {
        let directory = crate::storage::data_directory()?;
        std::fs::create_dir_all(&directory)?;
        let db = notes::open(&directory.join("notes.sqlite3"))?;
        Ok::<_, Box<dyn std::error::Error + Send + Sync>>(notes::reminder_schedule(
            &db,
            chrono::Utc::now().timestamp(),
        )?)
    });
    let task = cx.spawn(async move |cx| match read.await {
        Ok((mut ready, next)) => {
            cx.update(|cx| {
                let count = ready.len();
                match ready.pop() {
                    Some(reminder) => {
                        if let Err(error) = show(reminder, count, cx) {
                            super::report_note_error(error, cx);
                        }
                    }
                    None => {
                        if let Some((handle, _)) = cx.global_mut::<Scheduler>().popup.take() {
                            super::note_capsules::highlight(None, cx);
                            let _ = handle.update(cx, |_, window, _| window.remove_window());
                        }
                    }
                }
            });
            let Some(due) = next else { return };
            let now = chrono::Utc::now().timestamp();
            let wait = due.saturating_sub(now);
            if wait > 0 {
                cx.background_executor()
                    .timer(std::time::Duration::from_secs(wait as u64))
                    .await;
            }
            cx.update(reschedule);
        }
        Err(error) => cx.update(|cx| super::report_note_error(error.to_string(), cx)),
    });
    cx.global_mut::<Scheduler>().wait = Some(task);
}

pub(crate) fn next_local_preset(now: chrono::NaiveDateTime, evening: bool) -> Option<i64> {
    let hour = if evening { 18 } else { 9 };
    let next = now.date().succ_opt()?.and_hms_opt(hour, 0, 0)?;
    next.and_local_timezone(chrono::Local)
        .earliest()
        .map(|due| due.timestamp())
}

fn show(reminder: Reminder, count: usize, cx: &mut App) -> Result<(), String> {
    let note = reminder.note;
    if let Some((_, view)) = cx.global::<Scheduler>().popup.clone()
        && let Some(view) = view.upgrade()
    {
        view.update(cx, |popup, cx| {
            if (popup.reminder.note, popup.reminder.due) != (note, reminder.due) {
                popup.error = None;
            }
            popup.reminder = reminder;
            popup.count = count;
            cx.notify();
        });
        super::note_capsules::highlight(Some(note), cx);
        return Ok(());
    }
    let mut bounds = Bounds::centered(None, size(px(325.), px(135.)), cx);
    if let Some(display) = cx.primary_display() {
        let work = display.visible_bounds();
        bounds.origin = point(
            work.origin.x + work.size.width - bounds.size.width - px(16.),
            work.origin.y + work.size.height - bounds.size.height - px(16.),
        );
    }
    let options = WindowOptions {
        kind: WindowKind::PopUp,
        titlebar: None,
        show: false,
        is_resizable: false,
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_background: WindowBackgroundAppearance::Blurred,
        ..Default::default()
    };
    let (handle, view) = WindowHost::open_perch(options, Mode::Passive, cx, |window, cx| {
        window.set_window_title("spark233 Note Reminder");
        cx.new(|_| Popup {
            reminder,
            count,
            busy: false,
            error: None,
        })
    })?;
    let view = view.downgrade();
    let close_view = view.clone();
    handle
        .update(cx, |_, window, cx| {
            window.on_window_should_close(cx, move |window, cx| {
                let _ = close_view.update(cx, |view, cx| view.finish(false, window, cx));
                false
            });
            WindowHost::show(window, cx);
        })
        .map_err(|error| error.to_string())?;
    cx.global_mut::<Scheduler>().popup = Some((handle, view));
    super::note_capsules::highlight(Some(note), cx);
    Ok(())
}

struct Popup {
    reminder: Reminder,
    count: usize,
    busy: bool,
    error: Option<String>,
}

impl Popup {
    fn finish(&mut self, open: bool, window: &Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        let reminder = self.reminder.clone();
        let due = reminder.due;
        self.busy = true;
        let save = cx.background_spawn(async move {
            let db = notes::open(&crate::storage::data_directory()?.join("notes.sqlite3"))?;
            notes::acknowledge_reminder(&db, reminder.note, reminder.due)?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(reminder.note)
        });
        cx.spawn_in(window, async move |owner, cx| {
            let result = save.await;
            let _ = cx.update(|_, cx| {
                let _ = owner.update(cx, |owner, cx| match result {
                    Ok(note) => {
                        owner.busy = false;
                        if let Some(super::NotesWindow(_, view)) =
                            cx.try_global::<super::NotesWindow>()
                        {
                            let _ = view
                                .clone()
                                .update(cx, |v, cx| v.reminder_fired(note, due, cx));
                        }
                        super::note_capsules::refresh_note(note, cx);
                        if open {
                            cx.defer(move |cx| super::open_note(note, cx));
                        }
                        reschedule(cx);
                    }
                    Err(error) => {
                        owner.busy = false;
                        owner.error = Some(error.to_string());
                        cx.notify();
                    }
                });
            });
        })
        .detach();
        cx.notify();
    }
}

impl Render for Popup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let title = if self.reminder.title.trim().is_empty() {
            crate::i18n::tr("无标题便签", "Untitled note")
        } else {
            &self.reminder.title
        };
        let g = super::perch::glass(cx);
        div()
            .size_full()
            .rounded(px(20.))
            .overflow_hidden()
            .text_color(g.ink)
            .p_4()
            .flex()
            .flex_col()
            .justify_between()
            .gap_2()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .window_control_area(WindowControlArea::Drag)
                    .child(Icon::new(IconName::Bell).size(px(15.)).text_color(g.accent))
                    .child(crate::i18n::tr_format!(
                        "便签提醒（{}）",
                        "Note reminders ({})",
                        self.count
                    )),
            )
            .child(
                div()
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_clamp(2)
                    .child(title.to_owned()),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("dismiss-note-reminder")
                            .label(crate::i18n::tr("关闭提示", "Dismiss"))
                            .ghost()
                            .disabled(self.busy)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.finish(false, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("open-reminder-note")
                            .primary()
                            .label(crate::i18n::tr("打开便签", "Open note"))
                            .disabled(self.busy)
                            .on_click(
                                cx.listener(|view, _, window, cx| view.finish(true, window, cx)),
                            ),
                    ),
            )
            .when_some(self.error.clone(), |pane, error| {
                pane.child(Alert::error("note-reminder-error", error))
            })
    }
}

#[cfg(test)]
mod tests {
    use chrono::{Local, NaiveDate, TimeZone};

    #[test]
    fn tomorrow_presets_cross_the_date_boundary_before_and_after_six() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap();
        let tomorrow = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
        for hour in [9, 17, 18, 23] {
            let now = today.and_hms_opt(hour, 0, 0).unwrap();
            for (evening, expected) in [(true, 18), (false, 9)] {
                let due = super::next_local_preset(now, evening).unwrap();
                assert_eq!(
                    Local.timestamp_opt(due, 0).unwrap().naive_local(),
                    tomorrow.and_hms_opt(expected, 0, 0).unwrap()
                );
            }
        }
    }
}
