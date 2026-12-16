use super::*;

pub(super) fn start_launcher(
    cx: &mut App,
) -> Result<(AnyWindowHandle, WeakEntity<ui::Launcher>), String> {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(592.), px(60.)),
            cx,
        ))),
        titlebar: None,
        kind: WindowKind::PopUp,
        is_resizable: false,
        show: false,
        window_background: WindowBackgroundAppearance::Blurred,
        ..Default::default()
    };
    let initial_state = crate::storage::data_directory()
        .map_err(Into::into)
        .and_then(|dir| launcher::LauncherState::read(&dir))
        .map_err(|error| error.to_string())?;
    let (window, view) = WindowHost::open(options, Mode::Activate, cx, |window, cx| {
        window.set_window_title("spark233");
        cx.new(|cx| ui::Launcher::new(window, initial_state, cx))
    })?;
    let index = cx.background_spawn(async {
        launcher::index(
            &crate::storage::data_directory()?,
            &platform::programs_folders()?,
            None,
        )
    });
    let tray_view = view.downgrade();
    cx.set_global(LauncherWindow(window, tray_view.clone()));
    let moves = window
        .update(cx, |_, window, cx| {
            let size = view.read(cx).placement_size(window, cx);
            WindowHost::track_launcher(window, size, cx)
        })
        .map_err(|error| error.to_string())?;
    if let Ok(events) = moves {
        let watch = cx.spawn(async move |cx| {
            while let Ok(event) = events.recv().await {
                if window
                    .update(cx, |_, window, cx| {
                        if let Err(error) = WindowHost::update_launcher_position(window, event, cx)
                        {
                            eprintln!("Could not update launcher position: {error}");
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        WindowHost::hold(window, watch, cx);
    } else if let Err(error) = moves {
        eprintln!("Could not initialize launcher positioning: {error}");
    }
    let load = cx.spawn({
        let view = view.downgrade();
        async move |cx| {
            let result = index.await;
            let _ = window.update(cx, |_, window, cx| {
                let _ = view.update(cx, |view, cx| view.set_index(result, window, cx));
            });
        }
    });
    WindowHost::hold(window, load, cx);
    Ok((window, tray_view))
}

pub(crate) fn fit_launcher(window: &Window, size: (f32, f32), cx: &mut App) -> std::io::Result<()> {
    WindowHost::fit_launcher(window, size, cx)
}
