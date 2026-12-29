//! A view of small Markdown checklists. The textarea is the only owner of the text.
use super::*;
use crate::i18n::tr;
use gpui_kit::base::Disableable;
use gpui_kit::component::{
    button::{Button, ButtonVariants},
    input::TextareaState,
};

fn marker(line: &str) -> Option<(usize, bool, &str)> {
    let item = line.trim_start();
    let item = item
        .strip_prefix("- ")
        .or_else(|| item.strip_prefix("* "))
        .unwrap_or(item);
    let checked = match item.get(..3)? {
        "[x]" | "[X]" => true,
        "[ ]" => false,
        _ => return None,
    };
    let label = &item[3..];
    if !label.is_empty() && !label.starts_with(char::is_whitespace) {
        return None;
    }
    Some((line.len() - item.len() + 1, checked, label.trim_start()))
}

pub(crate) fn compact_rows(body: &str, width: f32, window: &Window) -> usize {
    let style = window.text_style();
    let mut rows = 0;
    for line in body.lines() {
        let (label, available) =
            marker(line).map_or((line, width), |(_, _, label)| (label, width - 24.));
        rows += if label.is_empty() {
            1
        } else {
            window
                .text_system()
                .shape_text(
                    label.to_owned().into(),
                    px(14.),
                    &[style.to_run(label.len())],
                    Some(px(available.max(1.))),
                    Some(20),
                )
                .map(|lines| {
                    lines
                        .iter()
                        .map(|l| 1 + l.wrap_boundaries().len())
                        .sum::<usize>()
                        .max(1)
                })
                .unwrap_or(1)
        };
        if rows >= 20 {
            break;
        }
    }
    rows
}

pub(crate) fn is_checklist(body: &str) -> bool {
    body.len() <= 16384
        && body.lines().take(201).count() <= 200
        && !body.contains("```")
        && body.lines().any(|line| marker(line).is_some())
}

fn toggled(body: &str, row: usize) -> Option<String> {
    let mut offset = 0;
    for (idx, line) in body.split_inclusive('\n').enumerate() {
        if idx == row {
            let (at, checked, _) = marker(line.trim_end_matches(['\r', '\n']))?;
            let mut text = body.to_owned();
            text.replace_range(
                offset + at..offset + at + 1,
                if checked { " " } else { "x" },
            );
            return Some(text);
        }
        offset += line.len();
    }
    None
}

pub(crate) fn toggle(
    body: &Entity<TextareaState>,
    row: usize,
    w: &mut Window,
    cx: &mut App,
) -> bool {
    let Some(text) = toggled(&body.read(cx).value(), row) else {
        return false;
    };
    body.update(cx, |input, cx| input.replace_all(text, w, cx));
    true
}

pub(crate) fn view(
    text: &str,
    disabled: bool,
    cx: &App,
    change: impl Fn(usize, &mut Window, &mut App) + 'static + Clone,
) -> Div {
    rows(text, disabled, false, cx, change)
}

pub(crate) fn rows(
    text: &str,
    disabled: bool,
    compact: bool,
    cx: &App,
    change: impl Fn(usize, &mut Window, &mut App) + 'static + Clone,
) -> Div {
    let g = glass(cx);
    div()
        .flex()
        .flex_col()
        .when(!compact, |d| d.gap_1())
        .text_size(px(if compact { 14. } else { 15. }))
        .line_height(px(if compact { 20. } else { 23. }))
        .children(text.lines().enumerate().map(|(i, line)| {
            let Some((_, checked, label)) = marker(line) else {
                return div().flex_shrink_0().min_h(px(12.)).child(line.to_owned());
            };
            let change = change.clone();
            let label = label.to_owned();
            let button = Button::new(("task-check", i))
                .xsmall()
                .ghost()
                .disabled(disabled)
                .accessibility_label(format!(
                    "{} {}",
                    if checked {
                        tr("取消勾选", "Uncheck")
                    } else {
                        tr("勾选", "Check")
                    },
                    label
                ))
                .child(
                    div()
                        .size(px(16.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(if checked { g.accent } else { g.muted })
                        .when(checked, |d| {
                            d.bg(g.accent).flex().items_center().justify_center().child(
                                Icon::new(IconName::Check)
                                    .size(px(13.))
                                    .text_color(cx.theme().primary_foreground),
                            )
                        }),
                )
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    change(i, w, cx);
                });
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap_1()
                .child(button)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .when(checked, |d| d.text_color(g.muted).line_through())
                        .child(label),
                )
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;
    #[test]
    fn checkboxes_preserve_unicode_and_line_endings() {
        let raw = "山里\r\n  - [ ] 📷 相机\r\n* [X] 衣物";
        let next = toggled(raw, 1).unwrap();
        assert_eq!(next, "山里\r\n  - [x] 📷 相机\r\n* [X] 衣物");
        assert_eq!(toggled(&next, 1).as_deref(), Some(raw));
        assert!(toggled(raw, 0).is_none());
        assert!(!is_checklist("[x](link)"));
    }
}
