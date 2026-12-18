use super::*;

pub(crate) fn show_screenshot_window(window: &mut Window, cx: &mut App) {
    if !platform::has_foreground(window) {
        WindowHost::show(window, cx);
    }
}

pub(crate) fn recognize_clipboard_image(path: std::path::PathBuf, window: &Window, cx: &mut App) {
    let source = window.window_handle();
    cx.defer(move |cx| {
        with_screenshots(cx, |view, window, cx| {
            let _ = source.update(cx, |_, source, cx| WindowHost::hide(source, cx, false));
            show_screenshot_window(window, cx);
            view.recognize(path, window, cx);
        })
    });
}

pub(super) fn with_screenshots(
    cx: &mut App,
    action: impl FnOnce(&mut ScreenshotPanel, &mut Window, &mut gpui_kit::Context<ScreenshotPanel>),
) {
    let result = ensure_screenshots_window(cx).and_then(|(handle, view)| {
        handle
            .update(cx, |_, window, cx| {
                view.update(cx, |panel, cx| action(panel, window, cx))
            })
            .and_then(|result| result)
            .map_err(|error| error.to_string())
    });
    if let Err(error) = result {
        platform::startup_error(
            format!(
                "{}: {error}",
                crate::i18n::tr("无法打开截图窗口", "Cannot open screenshot window")
            ),
            cx,
        )
        .detach();
    }
}

pub(super) fn edit_screenshot(id: String, cx: &mut App) {
    cx.defer(move |cx| with_screenshots(cx, |view, window, cx| view.capture(Some(id), window, cx)));
}

pub(super) fn restore_screenshot_cards(owner: AnyWindowHandle, cx: &mut App) {
    let cards = cx
        .background_spawn(async { crate::screenshots::pinned(&crate::storage::data_directory()?) });
    let restore = cx.spawn(async move |cx| {
        let result = cards.await;
        cx.update(|cx| match result {
            Ok(cards) => {
                for (image, bounds) in cards {
                    if let Err(error) = screenshot_cards::show(image, bounds, cx) {
                        platform::startup_error(error, cx).detach();
                    }
                }
            }
            Err(error) => platform::startup_error(error.to_string(), cx).detach(),
        });
    });
    WindowHost::hold(owner, restore, cx);
}

pub(super) fn open_screenshot_history(cx: &mut App) {
    with_screenshots(cx, |view, window, cx| {
        if !platform::has_foreground(window) {
            WindowHost::show(window, cx);
        }
        view.reload(cx);
    });
}

pub(super) fn ensure_screenshots_window(
    cx: &mut App,
) -> Result<(AnyWindowHandle, WeakEntity<ScreenshotPanel>), String> {
    if let Some(ScreenshotWindow(handle, view)) = cx.try_global::<ScreenshotWindow>() {
        return Ok((*handle, view.clone()));
    }
    let display = platform::host::cursor_monitor()
        .and_then(|monitor| {
            cx.displays()
                .into_iter()
                .find(|display| display.id() == monitor.display)
        })
        .or_else(|| cx.primary_display());
    let preferred = size(px(620.), px(430.));
    let bounds = display.as_ref().map_or_else(
        || Bounds::centered(None, preferred, cx),
        |display| {
            let work = display.visible_bounds();
            Bounds::new(
                point(
                    work.left() + (work.size.width - preferred.width) / 2.,
                    work.top() + (work.size.height - preferred.height) / 4.,
                ),
                preferred,
            )
        },
    );
    let options = WindowOptions {
        display_id: display.map(|display| display.id()),
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_min_size: Some(size(px(480.), px(320.))),
        titlebar: None,
        kind: WindowKind::Normal,
        is_resizable: true,
        is_minimizable: true,
        show: false,
        window_background: WindowBackgroundAppearance::MicaBackdrop,
        ..Default::default()
    };
    let (handle, view) = WindowHost::open(options, Mode::Activate, cx, |window, cx| {
        window.set_window_title(crate::i18n::tr("截图历史", "Screenshots"));
        window.on_window_should_close(cx, |window, cx| {
            dismiss(window, cx, true);
            false
        });
        cx.new(|cx| ScreenshotPanel::new(window, cx))
    })?;
    let weak = view.downgrade();
    cx.set_global(ScreenshotWindow(handle, weak.clone()));
    Ok((handle, weak))
}
