use super::*;

struct AppHotkeys(Vec<(platform::Hotkey, Task<()>)>);
impl Global for AppHotkeys {}

#[derive(Default)]
struct AuxHotkeys {
    screenshots: Option<(platform::Hotkey, Task<()>)>,
    screenshot_history: Option<(platform::Hotkey, Task<()>)>,
    desktop_cards: Option<(platform::Hotkey, Task<()>)>,
}
impl Global for AuxHotkeys {}

pub(super) fn install(cx: &mut App) {
    cx.set_global(AuxHotkeys::default());
    cx.set_global(AppHotkeys(Vec::new()));
}

fn bind_launcher_hotkey(
    spec: crate::settings::HotkeySpec,
    enabled: bool,
    cx: &mut App,
) -> Result<(), String> {
    let Some(LauncherWindow(window, view)) = cx.try_global::<LauncherWindow>() else {
        return Ok(());
    };
    let (window, view) = (*window, view.clone());
    WindowHost::rebind_hotkey(window, None, None, cx);
    if !enabled {
        let _ = window.update(cx, |_, window, cx| WindowHost::hide(window, cx, false));
        return Ok(());
    }
    if spec.double_tap_key().is_some() {
        return Ok(());
    }
    if spec.is_disabled() { return Ok(()); }
    let (hotkey, presses) = platform::Hotkey::register_spec(spec).map_err(|error| {
        crate::i18n::tr_format!(
            "无法注册快捷键 {}：{error}",
            "Could not register {}: {error}",
            spec.format()
        )
    })?;
    let listen = cx.spawn(async move |cx| {
        while presses.recv().await.is_ok() {
            let result = window.update(cx, |_, window, cx| {
                toggle_launcher_hotkey(window, &view, cx);
            });
            if result.is_err() {
                break;
            }
        }
    });
    WindowHost::rebind_hotkey(window, Some(hotkey), Some(listen), cx);
    Ok(())
}

fn toggle_launcher_hotkey(window: &mut Window, view: &WeakEntity<ui::Launcher>, cx: &mut App) {
    if platform::visible(window) && platform::has_foreground(window) {
        WindowHost::hide(window, cx, true);
    } else {
        show_launcher(window, view, true, cx);
    }
}

fn bind_clipboard_hotkey(
    spec: crate::settings::HotkeySpec,
    enabled: bool,
    cx: &mut App,
) -> Result<(), String> {
    let Some(ClipboardWindow(window, view)) = cx.try_global::<ClipboardWindow>() else {
        return Ok(());
    };
    let (window, view) = (*window, view.clone());
    WindowHost::rebind_hotkey(window, None, None, cx);
    if !enabled {
        let _ = window.update(cx, |_, window, cx| {
            WindowHost::hide(window, cx, false);
            let _ = view.update(cx, |view, cx| {
                view.configure_win_v(win_v::Action::Disable, cx)
            });
        });
        return Ok(());
    }
    if spec.double_tap_key().is_some() {
        return Ok(());
    }
    if spec.is_disabled() { return Ok(()); }
    let (hotkey, presses) = platform::Hotkey::register_spec(spec).map_err(|error| {
        crate::i18n::tr_format!(
            "无法注册快捷键 {}：{error}",
            "Could not register {}: {error}",
            spec.format()
        )
    })?;
    let task = watch_clipboard_hotkey(window, view, presses, cx);
    WindowHost::rebind_hotkey(window, Some(hotkey), Some(task), cx);
    Ok(())
}

fn bind_notes_hotkey(
    spec: crate::settings::HotkeySpec,
    enabled: bool,
    cx: &mut App,
) -> Result<(), String> {
    let Some(NotesWindow(window, view)) = cx.try_global::<NotesWindow>() else {
        return Ok(());
    };
    let (window, view) = (*window, view.clone());
    WindowHost::rebind_hotkey(window, None, None, cx);
    if !enabled {
        let _ = window.update(cx, |_, window, cx| WindowHost::hide(window, cx, false));
        return Ok(());
    }
    if spec.is_disabled() { return Ok(()); }
    let (hotkey, presses) = platform::Hotkey::register_spec(spec).map_err(|error| {
        crate::i18n::tr_format!(
            "无法注册快捷键 {}：{error}",
            "Could not register {}: {error}",
            spec.format()
        )
    })?;
    let task = cx.spawn(async move |cx| {
        while presses.recv().await.is_ok() {
            if window
                .update(cx, |_, window, cx| {
                    if platform::visible(window) {
                        let _ = view.update(cx, |view, cx| view.request_close(window, cx));
                    } else {
                        WindowHost::show(window, cx);
                    }
                })
                .is_err()
            {
                break;
            }
        }
    });
    WindowHost::rebind_hotkey(window, Some(hotkey), Some(task), cx);
    Ok(())
}

fn bind_screenshots_hotkey(
    spec: crate::settings::HotkeySpec,
    enabled: bool,
    cx: &mut App,
) -> Result<(), String> {
    if cx.has_global::<AuxHotkeys>() {
        cx.global_mut::<AuxHotkeys>().screenshots = None;
    }
    if !enabled {
        if let Some(ScreenshotWindow(window, _)) = cx.try_global::<ScreenshotWindow>() {
            let window = *window;
            let _ = window.update(cx, |_, window, cx| WindowHost::hide(window, cx, false));
        }
        return Ok(());
    }
    if spec.is_disabled() { return Ok(()); }
    let (hotkey, presses) = platform::Hotkey::register_spec(spec).map_err(|error| {
        crate::i18n::tr_format!(
            "无法注册快捷键 {}：{error}",
            "Could not register {}: {error}",
            spec.format()
        )
    })?;
    let task = cx.spawn(async move |cx| {
        while presses.recv().await.is_ok() {
            cx.update(|cx| with_screenshots(cx, |view, window, cx| view.capture(None, window, cx)));
        }
    });
    cx.global_mut::<AuxHotkeys>().screenshots = Some((hotkey, task));
    Ok(())
}

fn bind_screenshot_history_hotkey(
    spec: crate::settings::HotkeySpec,
    enabled: bool,
    cx: &mut App,
) -> Result<(), String> {
    if !enabled {
        return Ok(());
    }
    if spec.is_disabled() { return Ok(()); }
    let (hotkey, presses) = platform::Hotkey::register_spec(spec).map_err(|error| {
        crate::i18n::tr_format!(
            "无法注册截图历史快捷键（{}）：{error}",
            "Could not register screenshot history ({}) {error}",
            spec.format()
        )
    })?;
    let task = cx.spawn(async move |cx| {
        while presses.recv().await.is_ok() {
            cx.update(open_screenshot_history);
        }
    });
    cx.global_mut::<AuxHotkeys>().screenshot_history = Some((hotkey, task));
    Ok(())
}

fn bind_aux_hotkeys(hotkeys: &crate::settings::HotkeysConfig, cx: &mut App) -> Result<(), String> {
    let probe = cx.try_global::<WindowProbe>().is_some_and(|p| p.0);
    if !cx.has_global::<AuxHotkeys>() {
        cx.set_global(AuxHotkeys::default());
    }
    // Drop old hotkeys before registering new ones so overlapping rebinds succeed.
    cx.global_mut::<AuxHotkeys>().desktop_cards = None;

    if !probe && !hotkeys.desktop_cards.is_disabled() {
        let (hk, presses) =
            platform::Hotkey::register_spec(hotkeys.desktop_cards).map_err(|error| {
                format!(
                    "{} {}: {error}",
                    crate::i18n::tr("桌面卡片", "Desktop Cards"),
                    hotkeys.desktop_cards.format()
                )
            })?;
        let task = cx.spawn(async move |cx| {
            while presses.recv().await.is_ok() {
                cx.update(desktop_cards_view::open_overview);
            }
        });
        cx.global_mut::<AuxHotkeys>().desktop_cards = Some((hk, task));
    }
    Ok(())
}

pub(crate) fn reload_app_hotkeys(cx: &mut App) {
    // Release previous app hotkeys before re-registering.
    if cx.has_global::<AppHotkeys>() {
        cx.global_mut::<AppHotkeys>().0.clear();
    } else {
        cx.set_global(AppHotkeys(Vec::new()));
    }
    if cx
        .try_global::<HotkeyRecording>()
        .is_some_and(|state| state.0)
    {
        return;
    }
    let Some(view) = launcher_catalog(cx) else {
        return;
    };
    let bindings = view.read(cx).model().read(cx).state.app_hotkeys.clone();
    if bindings.is_empty() {
        return;
    }
    let shortcuts = view.read(cx).shortcuts_map(cx);
    let mut active = Vec::new();
    let mut errors = Vec::new();
    for binding in bindings {
        if binding.spec.is_disabled() { continue; }
        let target = shortcuts
            .get(&binding.app_id)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or(binding.app_id);
        match platform::Hotkey::register_spec(binding.spec) {
            Ok((hk, presses)) => {
                let task = cx.spawn(async move |_| {
                    while presses.recv().await.is_ok() {
                        let _ = platform::host::open_target(&target, None, false);
                    }
                });
                active.push((hk, task));
            }
            Err(error) => errors.push(format!(
                "{} {}: {error}",
                binding.name,
                binding.spec.format()
            )),
        }
    }
    cx.global_mut::<AppHotkeys>().0 = active;
    if !errors.is_empty() {
        platform::startup_error(errors.join("\n"), cx).detach();
    }
}

#[derive(Default)]
struct HotkeyRecording(bool);
impl Global for HotkeyRecording {}

fn release_host_hotkeys(cx: &mut App) {
    // Drop all current bindings before re-registering so swapping two hotkeys never self-conflicts.
    for handle in [
        cx.try_global::<LauncherWindow>().map(|w| w.0),
        cx.try_global::<ClipboardWindow>().map(|w| w.0),
        cx.try_global::<NotesWindow>().map(|w| w.0),
        cx.try_global::<ScreenshotWindow>().map(|w| w.0),
    ]
    .into_iter()
    .flatten()
    {
        WindowHost::rebind_hotkey(handle, None, None, cx);
    }
    if cx.has_global::<AuxHotkeys>() {
        let aux = cx.global_mut::<AuxHotkeys>();
        aux.screenshots = None;
        aux.screenshot_history = None;
        aux.desktop_cards = None;
    }
}

pub(super) fn bind_host_hotkeys(
    settings: &crate::settings::HostSettings,
    cx: &mut App,
) -> Vec<String> {
    use crate::settings::ModuleId;
    if cx
        .try_global::<HotkeyRecording>()
        .is_some_and(|state| state.0)
    {
        return Vec::new();
    }
    release_host_hotkeys(cx);
    let probe = cx.try_global::<WindowProbe>().is_some_and(|p| p.0);
    let launcher_spec = if probe {
        crate::settings::HotkeySpec::new(
            windows_sys::Win32::UI::Input::KeyboardAndMouse::MOD_CONTROL
                | windows_sys::Win32::UI::Input::KeyboardAndMouse::MOD_ALT
                | windows_sys::Win32::UI::Input::KeyboardAndMouse::MOD_SHIFT,
            u32::from(b'R'),
        )
    } else {
        settings.hotkeys.launcher
    };
    let mut warnings = Vec::new();
    if let Err(e) = bind_launcher_hotkey(
        launcher_spec,
        settings.module_enabled(ModuleId::Launcher),
        cx,
    ) {
        warnings.push(e);
    }
    if let Err(e) = bind_clipboard_hotkey(
        settings.hotkeys.clipboard,
        settings.module_enabled(ModuleId::Clipboard),
        cx,
    ) {
        warnings.push(e);
    }
    if let Err(e) = bind_notes_hotkey(
        settings.hotkeys.notes,
        settings.module_enabled(ModuleId::Notes),
        cx,
    ) {
        warnings.push(e);
    }
    if let Err(e) = bind_screenshots_hotkey(
        settings.hotkeys.screenshots,
        settings.module_enabled(ModuleId::Screenshots),
        cx,
    ) {
        warnings.push(e);
    }
    if let Err(error) = bind_aux_hotkeys(&settings.hotkeys, cx) {
        warnings.push(error);
    }
    if let Err(error) = bind_screenshot_history_hotkey(
        settings.hotkeys.screenshot_history,
        settings.module_enabled(ModuleId::Screenshots),
        cx,
    ) {
        warnings.push(error);
    }

    warnings
}

pub(super) fn set_hotkey_recording(recording: bool, cx: &mut App) -> Result<(), String> {
    cx.set_global(HotkeyRecording(recording));
    if recording {
        release_host_hotkeys(cx);
    }
    let warnings = if recording {
        Vec::new()
    } else {
        bind_host_hotkeys(&host_settings(cx), cx)
    };
    reload_app_hotkeys(cx);
    if warnings.is_empty() {
        Ok(())
    } else {
        Err(warnings.join("; "))
    }
}

fn watch_clipboard_hotkey(
    window: AnyWindowHandle,
    view: WeakEntity<HistoryPanel>,
    presses: async_channel::Receiver<()>,
    cx: &mut App,
) -> Task<()> {
    cx.spawn(async move |cx| {
        while presses.recv().await.is_ok() {
            if window
                .update(cx, |_, window, cx| {
                    toggle_clipboard_hotkey(window, &view, cx)
                })
                .is_err()
            {
                break;
            }
        }
    })
}

pub(super) fn toggle_clipboard_hotkey(
    window: &mut Window,
    view: &WeakEntity<HistoryPanel>,
    cx: &mut App,
) {
    if platform::visible(window) {
        let _ = view.update(cx, |view, cx| {
            view.cancel_paste(cx);
            view.flush_draft(cx);
        });
        WindowHost::hide(window, cx, true);
    } else {
        WindowHost::show(window, cx);
    }
}

pub(super) fn start_win_v(
    window: AnyWindowHandle,
    view: WeakEntity<HistoryPanel>,
    incoming: async_channel::Receiver<win_v::Action>,
    cx: &mut App,
) -> Task<()> {
    cx.spawn(async move |cx| {
        let mut binding = None;
        let mut state = win_v::State::default();
        while let Ok(action) = incoming.recv().await {
            let clipboard_enabled = cx.update(|cx| host_settings(cx).module_enabled(crate::settings::ModuleId::Clipboard));
            let action = action.for_clipboard_module(clipboard_enabled);
            if matches!(action, win_v::Action::Disable) {
                binding = None;
            }
            let result = cx.background_spawn(async move {
                win_v::configure(&crate::storage::data_directory()?, action)
            }).await;
            let mut error = None;
            match result {
                Ok(updated) => {
                    state = updated;
                    let clipboard_enabled = cx.update(|cx| host_settings(cx).module_enabled(crate::settings::ModuleId::Clipboard));
                    if !state.enabled || !clipboard_enabled {
                        binding = None;
                    } else if binding.is_none() {
                        match platform::Hotkey::win_v() {
                            Ok((hotkey, presses)) => {
                                let task = cx.update(|cx| {
                                    watch_clipboard_hotkey(window, view.clone(), presses, cx)
                                });
                                binding = Some((hotkey, task));
                            }
                            Err(registration) => {
                                if registration.raw_os_error() != Some(windows_sys::Win32::Foundation::ERROR_HOTKEY_ALREADY_REGISTERED as i32) {
                                    error = Some(registration.to_string());
                                }
                            }
                        }
                    }
                }
                Err(failed) => error = Some(failed.to_string()),
            }
            if window.update(cx, |_, _, cx| {
                let _ = view.update(cx, |view, cx| view.finish_win_v(state, binding.is_some(), error, cx));
            }).is_err() {
                break;
            }
        }
    })
}
