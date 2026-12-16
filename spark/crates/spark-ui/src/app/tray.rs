use super::*;

struct TrayState {
    owner: AnyWindowHandle,
    listener: Option<Task<()>>,
}
impl Global for TrayState {}

pub(super) fn start_tray(
    launcher: AnyWindowHandle,
    show: bool,
    cx: &mut App,
) -> Result<(), String> {
    cx.set_global(TrayState {
        owner: launcher,
        listener: None,
    });
    cx.on_app_quit(move |cx| {
        let _ = launcher.update(cx, |_, window, _| platform::tray::remove(window));
        std::future::ready(())
    })
    .detach();
    if show {
        install_tray_icon(cx)?;
    }
    Ok(())
}

pub(super) fn sync_tray_visibility(show: bool, cx: &mut App) -> Result<(), String> {
    let tray = cx.global::<TrayState>();
    if show == tray.listener.is_some() {
        return Ok(());
    }
    if show {
        install_tray_icon(cx)
    } else {
        let owner = tray.owner;
        owner
            .update(cx, |_, window, _| platform::tray::remove(window))
            .map_err(|error| error.to_string())?;
        cx.global_mut::<TrayState>().listener = None;
        Ok(())
    }
}

fn install_tray_icon(cx: &mut App) -> Result<(), String> {
    let launcher = cx.global::<TrayState>().owner;
    let events = launcher
        .update(cx, |_, window, _| platform::tray::install(window))
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    let listener = cx.spawn(async move |cx| {
        while let Ok(command) = events.recv().await {
            cx.update(|cx| dispatch_tray_command(command, cx));
        }
    });
    let st = cx.global_mut::<TrayState>();
    st.listener = Some(listener);
    Ok(())
}

pub(super) fn dispatch_tray_command(command: platform::tray::Command, cx: &mut App) {
    use platform::tray::Command as Tray;
    match command {
        Tray::OpenMenu(x, y) => tray_menu::show(x, y, cx),
        Tray::Launcher => {
            run_builtin_action(launcher::commands::PaneBuiltinAction::OpenLauncher, cx)
        }
        Tray::Clipboard | Tray::Notes => {
            let handle = if matches!(command, Tray::Clipboard) {
                cx.global::<ClipboardWindow>().0
            } else {
                cx.global::<NotesWindow>().0
            };
            let _ = handle.update(cx, |_, window, cx| {
                if !platform::visible(window) {
                    WindowHost::show(window, cx);
                } else if matches!(command, Tray::Notes) {
                    platform::show(window, true);
                }
            });
        }
        Tray::Screenshots => open_screenshot_history(cx),
        Tray::Settings => open_settings(cx),
        Tray::Quit => {
            request_quit(cx);
        }
    }
}
