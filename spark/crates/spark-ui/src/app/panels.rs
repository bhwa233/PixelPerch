use super::*;

pub(crate) fn open_dictionary(text: Option<String>, cx: &mut App) {
    cx.defer(move |cx| {
        if let Some(DictionaryWindow(handle, view)) = cx.try_global::<DictionaryWindow>() {
            let (handle, view) = (*handle, view.clone());
            if handle
                .update(cx, |_, window, cx| {
                    WindowHost::show(window, cx);
                    let _ = view.update(cx, |view, cx| view.show(text.clone(), window, cx));
                })
                .is_ok()
            {
                return;
            }
        }
        let options = WindowOptions {
            kind: WindowKind::Normal,
            is_resizable: true,
            is_minimizable: true,
            titlebar: None,
            show: true,
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(655.), px(390.)),
                cx,
            ))),
            window_min_size: Some(size(px(480.), px(300.))),
            window_background: WindowBackgroundAppearance::Blurred,
            ..Default::default()
        };
        match WindowHost::open(options, Mode::Activate, cx, |window, cx| {
            window.set_window_title(crate::i18n::tr("离线词典", "Offline Dictionary"));
            cx.new(|cx| {
                let mut view = DictionaryPanel::new(window, cx);
                view.show(text, window, cx);
                view
            })
        }) {
            Ok((handle, view)) => cx.set_global(DictionaryWindow(handle, view.downgrade())),
            Err(error) => platform::startup_error(error, cx).detach(),
        }
    });
}

pub(crate) fn open_file_search(query: String, launcher: &Window, cx: &mut App) {
    WindowHost::hide(launcher, cx, true);
    show_file_search(query, cx);
}

pub(super) fn show_file_search(query: String, cx: &mut App) {
    cx.defer(move |cx| {
        let existing = cx
            .try_global::<FileSearchWindow>()
            .map(|entry| (entry.0, entry.1.clone()));
        if let Some((handle, view)) = existing
            && handle
                .update(cx, |_, window, cx| {
                    WindowHost::show(window, cx);
                    let _ = view.update(cx, |view, cx| view.search(&query, window, cx));
                })
                .is_ok()
        {
            return;
        }
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(880.), px(580.)),
                cx,
            ))),
            window_min_size: Some(size(px(640.), px(420.))),
            titlebar: None,
            kind: WindowKind::Normal,
            is_resizable: true,
            is_minimizable: true,
            show: false,
            window_background: WindowBackgroundAppearance::Blurred,
            ..Default::default()
        };
        match WindowHost::open(options, Mode::Activate, cx, |window, cx| {
            window.set_window_title(crate::i18n::tr("文件搜索", "File Search"));
            cx.new(|cx| {
                let mut view = FilePanel::new(window, cx);
                view.search(&query, window, cx);
                view
            })
        }) {
            Ok((handle, view)) => {
                cx.set_global(FileSearchWindow(handle, view.downgrade()));
                let _ = handle.update(cx, |_, window, cx| WindowHost::show(window, cx));
            }
            Err(error) => platform::startup_error(error, cx).detach(),
        }
    });
}
