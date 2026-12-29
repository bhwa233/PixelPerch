use crate::{platform, settings};
use gpui_kit::component::{Theme, ThemeMode as KitThemeMode};
use gpui_kit::*;
use std::collections::HashMap;
use windows_sys::Win32::Foundation::HWND;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Activate,
    Passive,
    Card,
}

struct HostedWindow {
    handle: AnyWindowHandle,
    mode: Mode,
    use_glass: bool,
    perch: bool,
    previous: Option<HWND>,
    hotkey: Option<platform::Hotkey>,
    hotkey_task: Option<Task<()>>,
    panel_keys: Option<platform::panel_keys::PanelKeys>,
    launcher_position: Option<platform::launcher_position::LauncherPosition>,
    launcher_size: (f32, f32),
    launcher_hidden_at: Option<std::time::Instant>,
    tasks: Vec<Task<()>>,
}

#[derive(Default)]
pub(crate) struct WindowHost {
    windows: HashMap<WindowId, HostedWindow>,
    clipboard_over_launcher: bool,
}

impl Global for WindowHost {}

impl WindowHost {
    pub fn install(cx: &mut App) {
        cx.set_global(Self::default());
        cx.on_window_closed(|cx, id| {
            cx.global_mut::<Self>().windows.remove(&id);
        })
        .detach();
        cx.on_app_quit(|cx| {
            cx.global_mut::<Self>().windows.clear();
            std::future::ready(())
        })
        .detach();
    }

    pub(super) fn open<V: Render>(
        options: WindowOptions,
        mode: Mode,
        cx: &mut App,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
    ) -> Result<(AnyWindowHandle, Entity<V>), String> {
        Self::open_inner(options, mode, false, cx, build)
    }

    pub(super) fn open_perch<V: Render>(
        options: WindowOptions,
        mode: Mode,
        cx: &mut App,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
    ) -> Result<(AnyWindowHandle, Entity<V>), String> {
        Self::open_inner(options, mode, true, cx, build)
    }

    fn open_inner<V: Render>(
        mut options: WindowOptions,
        mode: Mode,
        perch: bool,
        cx: &mut App,
        build: impl FnOnce(&mut Window, &mut App) -> Entity<V>,
    ) -> Result<(AnyWindowHandle, Entity<V>), String> {
        let show = options.show;
        let activate = mode == Mode::Activate;
        let native_caption = options.titlebar.as_ref().is_some_and(|bar| !bar.appears_transparent);
        let popup_resizable = options.kind == WindowKind::PopUp && options.is_resizable;
        // GlassHost disables DWM non-client rendering, including the native caption.
        let use_glass = !native_caption && options.window_background != WindowBackgroundAppearance::Transparent;
        if !native_caption {
            options.window_background = WindowBackgroundAppearance::Transparent;
        }
        let previous = (show && activate).then(platform::foreground);
        let bounds = options.window_bounds;
        let display = options.display_id;
        options.focus = show && activate;
        let (handle, entity) =
            gpui_kit::open_window(options, cx, build).map_err(|error| error.to_string())?;
        let is_dark = Theme::global(cx).is_dark();
        handle
            .update(cx, |_, window, cx| {
                if popup_resizable {
                    platform::enable_resize_frame(window, false)?;
                } else if native_caption {
                    platform::enable_resize_frame(window, true)?;
                    platform::sync_caption_theme(window);
                    window.observe_window_appearance(|window, _| platform::sync_caption_theme(window)).detach();
                }
                if use_glass {
                    let glass = if perch { super::perch::material(is_dark, cx) } else { 0 };
                    Self::apply_material(window, is_dark, glass)?;
                }
                if !activate {
                    if mode == Mode::Card {
                        platform::keep_mouse_passive(window)?;
                    }
                    if !show && let Some(WindowBounds::Windowed(bounds)) = bounds {
                        platform::place_passive(window, bounds, display)?;
                        window.bounds_changed(cx);
                    }
                }
                Ok::<_, std::io::Error>(())
            })
            .map_err(|error| error.to_string())?
            .map_err(|error| error.to_string())?;
        cx.global_mut::<Self>().windows.insert(
            handle.window_id(),
            HostedWindow {
                handle,
                mode,
                use_glass,
                perch,
                previous,
                hotkey: None,
                hotkey_task: None,
                panel_keys: None,
                launcher_position: None,
                launcher_size: (592., 60.),
                launcher_hidden_at: None,
                tasks: Vec::new(),
            },
        );
        Ok((handle, entity))
    }

    fn apply_material(window: &Window, dark: bool, glass: u32) -> std::io::Result<()> {
        unsafe extern "C" {
            fn pane_glass_attach(input: HWND, dark: bool, glass: u32) -> i32;
        }
        let result = unsafe { pane_glass_attach(platform::hwnd(window), dark, glass) };
        windows::core::HRESULT(result)
            .ok()
            .map_err(std::io::Error::other)
    }

    pub fn apply_appearance(cfg: &settings::HostSettings, cx: &mut App) {
        let (mode, accent) = super::perch::effective_appearance(cfg, cx);
        match mode {
            settings::ThemeMode::System => Theme::sync_system_appearance(None, cx),
            settings::ThemeMode::Light => Theme::change(KitThemeMode::Light, None, cx),
            settings::ThemeMode::Dark => Theme::change(KitThemeMode::Dark, None, cx),
        }
        apply_pane_tokens(cfg, &accent, cx);
        let is_dark = Theme::global(cx).is_dark();
        let targets: Vec<_> = cx
            .try_global::<Self>()
            .map(|host| {
                host.windows
                    .values()
                    .filter(|w| w.use_glass)
                    .map(|w| (w.handle, w.perch))
                    .collect()
            })
            .unwrap_or_default();
        // The settings window is still borrowed while its change handler runs.
        cx.defer(move |cx| {
            let glass = super::perch::material(is_dark, cx);
            for (handle, perch) in targets {
                let _ = handle.update(cx, |_, window, _| {
                    if let Err(error) = Self::apply_material(window, is_dark, if perch { glass } else { 0 }) {
                        eprintln!("Could not update window glass: {error}");
                    }
                    window.refresh();
                });
            }
        });
    }

    pub fn own(
        window: AnyWindowHandle,
        hotkey: Option<platform::Hotkey>,
        tasks: Vec<Task<()>>,
        cx: &mut App,
    ) {
        if let Some(hosted) = cx.global_mut::<Self>().windows.get_mut(&window.window_id()) {
            hosted.hotkey = hotkey;
            hosted.tasks = tasks;
        }
    }

    pub fn rebind_hotkey(
        window: AnyWindowHandle,
        hotkey: Option<platform::Hotkey>,
        task: Option<Task<()>>,
        cx: &mut App,
    ) {
        if let Some(hosted) = cx.global_mut::<Self>().windows.get_mut(&window.window_id()) {
            hosted.hotkey = hotkey;
            hosted.hotkey_task = task;
        }
    }

    pub fn hold(window: AnyWindowHandle, task: Task<()>, cx: &mut App) {
        if let Some(hosted) = cx.global_mut::<Self>().windows.get_mut(&window.window_id()) {
            hosted.tasks.push(task);
        }
    }

    pub fn show(window: &mut Window, cx: &mut App) {
        Self::present(window, cx, false);
    }

    pub(super) fn show_from_launcher(window: &mut Window, cx: &mut App) {
        Self::present(window, cx, true);
    }

    fn present(window: &mut Window, cx: &mut App, from_launcher: bool) {
        let id = window.window_handle().window_id();
        if !platform::visible(window)
            && let Some(size) = cx
                .global::<Self>()
                .windows
                .get(&id)
                .filter(|hosted| hosted.launcher_position.is_some())
                .map(|hosted| hosted.launcher_size)
            && let Err(error) = Self::place_launcher(window, size, cx)
        {
            eprintln!("Could not place launcher: {error}");
        }
        let mut activate_clipboard = false;
        if let Some((clipboard, view)) = cx
            .try_global::<super::ClipboardWindow>()
            .map(|entry| (entry.0, entry.1.clone()))
            && clipboard.window_id() == id
            && !platform::visible(window)
        {
            let over_launcher = cx
                .try_global::<super::LauncherWindow>()
                .map(|entry| entry.0)
                .is_some_and(|handle| {
                    handle
                        .update(cx, |_, launcher, _| {
                            platform::visible(launcher) && platform::has_foreground(launcher)
                        })
                        .unwrap_or(false)
                });
            cx.global_mut::<Self>().clipboard_over_launcher = over_launcher;
            super::card_workspace::close_active(cx);
            let mode = if super::host_settings(cx).module_enabled(settings::ModuleId::Launcher) {
                platform::panel_keys::Mode::ClipboardWithSend
            } else {
                platform::panel_keys::Mode::Clipboard
            };
            let source = platform::foreground() as usize;
            activate_clipboard = from_launcher || over_launcher
                || !cx
                    .global_mut::<Self>()
                    .windows
                    .get_mut(&id)
                    .and_then(|hosted| hosted.panel_keys.as_mut())
                    .is_some_and(|keys| keys.begin(source, mode));
            if !activate_clipboard && let Err(error) = platform::keep_mouse_passive(window) {
                eprintln!("Could not make the clipboard window passive: {error}");
                activate_clipboard = true;
            }
            if activate_clipboard && let Some(keys) = Self::panel_keys(window, cx) {
                keys.end();
            }
            let _ = view.update(cx, |view, cx| view.reset_on_open(window, cx));
            if let Err(error) = platform::place_near_cursor(window) {
                eprintln!("Could not place clipboard near the pointer: {error}");
            }
        }
        let mut activate_launcher = false;
        if let Some(hosted) = cx.global_mut::<Self>().windows.get_mut(&id) {
            let activate = hosted.mode == Mode::Activate;
            activate_launcher = hosted.launcher_position.is_some();
            if hosted.mode != Mode::Card && !platform::has_foreground(window) {
                hosted.previous = Some(platform::foreground());
            }
            platform::show(window, activate && !activate_launcher);
        }
        if activate_launcher {
            // GPUI applies its original centered placement on the first activation.
            // The launcher has already placed itself on the chosen monitor.
            platform::engage_popup(window);
        }
        if activate_clipboard && !platform::engage_popup(window) {
            window.activate_window();
        }
    }

    pub(super) fn listen_panel_keys(
        window: &Window,
        cx: &mut App,
    ) -> crate::storage::Result<async_channel::Receiver<platform::panel_keys::Press>> {
        let (keys, presses) = platform::panel_keys::PanelKeys::listen(window)?;
        cx.global_mut::<Self>()
            .windows
            .get_mut(&window.window_handle().window_id())
            .expect("clipboard window is hosted")
            .panel_keys = Some(keys);
        Ok(presses)
    }

    pub(super) fn track_launcher(
        window: &Window,
        size: (f32, f32),
        cx: &mut App,
    ) -> crate::storage::Result<async_channel::Receiver<platform::launcher_position::DragEvent>>
    {
        let path = crate::storage::data_directory()?.join("launcher-position.json");
        let position = platform::launcher_position::LauncherPosition::load(path)?;
        let events = platform::launcher_position::listen(window)?;
        let hosted = cx
            .global_mut::<Self>()
            .windows
            .get_mut(&window.window_handle().window_id())
            .expect("launcher window is hosted");
        hosted.launcher_position = Some(position);
        hosted.launcher_size = size;
        Ok(events)
    }

    fn launcher_position<'a>(
        window: &Window,
        cx: &'a mut App,
    ) -> Option<&'a mut platform::launcher_position::LauncherPosition> {
        cx.global_mut::<Self>()
            .windows
            .get_mut(&window.window_handle().window_id())
            .and_then(|hosted| hosted.launcher_position.as_mut())
    }

    fn place_launcher(window: &Window, size: (f32, f32), cx: &mut App) -> std::io::Result<()> {
        let displays = cx.displays();
        // A non-input desktop can't query the cursor. Its primary display is still available.
        let default = platform::host::cursor_monitor()
            .map(|monitor| monitor.display)
            .or_else(|| cx.primary_display().map(|display| display.id()));
        if let Some(default) = default
            && let Some(position) = Self::launcher_position(window, cx)
        {
            position.reveal(window, &displays, default, size)?;
        }
        Ok(())
    }

    pub(super) fn update_launcher_position(
        window: &Window,
        event: platform::launcher_position::DragEvent,
        cx: &mut App,
    ) -> crate::storage::Result<()> {
        use platform::launcher_position::DragEvent;
        let size = cx.global::<Self>().windows[&window.window_handle().window_id()].launcher_size;
        match event {
            DragEvent::Moved(origin) => {
                let destination = platform::host::cursor_monitor()
                    .and_then(|monitor| {
                        cx.displays()
                            .into_iter()
                            .find(|d| d.id() == monitor.display)
                    })
                    .or_else(|| window.display(cx));
                if let Some(display) = destination
                    && let Some(position) = Self::launcher_position(window, cx)
                {
                    position.record(display.as_ref(), origin, size)?;
                    position.fit(window, size)?;
                }
            }
            DragEvent::Reset => {
                if let Some(position) = Self::launcher_position(window, cx) {
                    position.reset()?;
                    Self::place_launcher(window, size, cx)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn fit_launcher(
        window: &Window,
        size: (f32, f32),
        cx: &mut App,
    ) -> std::io::Result<()> {
        platform::resize_window(window, size.0, size.1)?;
        if let Some(hosted) = cx
            .global_mut::<Self>()
            .windows
            .get_mut(&window.window_handle().window_id())
        {
            hosted.launcher_size = size;
            if let Some(position) = &hosted.launcher_position {
                position.fit(window, size)?;
            }
        }
        Ok(())
    }

    pub(super) fn panel_keys<'a>(
        window: &Window,
        cx: &'a mut App,
    ) -> Option<&'a mut platform::panel_keys::PanelKeys> {
        cx.global_mut::<Self>()
            .windows
            .get_mut(&window.window_handle().window_id())
            .and_then(|hosted| hosted.panel_keys.as_mut())
    }

    pub fn hide(window: &Window, cx: &mut App, restore: bool) {
        let id = window.window_handle().window_id();
        if cx
            .try_global::<super::LauncherWindow>()
            .is_some_and(|entry| entry.0.window_id() == id)
            && platform::visible(window)
            && let Some(hosted) = cx.global_mut::<Self>().windows.get_mut(&id)
        {
            hosted.launcher_hidden_at = Some(std::time::Instant::now());
            let handle = hosted.handle;
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    if !platform::visible(window)
                        && let Some(view) = super::launcher_catalog(cx)
                    {
                        view.update(cx, |view, cx| view.cancel_search(cx));
                    }
                });
            });
        }
        if cx
            .try_global::<super::ClipboardWindow>()
            .is_some_and(|entry| entry.0.window_id() == id)
        {
            cx.global_mut::<Self>().clipboard_over_launcher = false;
        }
        if let Some(keys) = Self::panel_keys(window, cx) {
            keys.end();
        }
        if let Some(hosted) = cx.global_mut::<Self>().windows.get_mut(&id)
            && let Some(previous) = hosted.previous.take()
            && restore
        {
            platform::restore_foreground(window, previous);
        }
        platform::hide(window);
    }

    pub(super) fn clipboard_over_launcher(cx: &App) -> bool {
        cx.try_global::<Self>()
            .is_some_and(|host| host.clipboard_over_launcher)
    }

    pub(super) fn launcher_hidden_at(window: &Window, cx: &App) -> Option<std::time::Instant> {
        cx.global::<Self>()
            .windows
            .get(&window.window_handle().window_id())
            .and_then(|hosted| hosted.launcher_hidden_at)
    }

    pub fn begin_paste(
        window: &Window,
        content: platform::clipboard::Paste,
        cx: &mut App,
    ) -> std::io::Result<platform::PasteTarget> {
        let target = match super::card_workspace::paste_target(window, cx) {
            Some(target) => target,
            None => Self::previous(window, cx),
        }
        .ok_or_else(|| std::io::Error::other("No foreground window was recorded"))?;
        platform::begin_paste(window, target, content)
    }

    pub(super) fn previous(window: &Window, cx: &App) -> Option<HWND> {
        cx.global::<Self>()
            .windows
            .get(&window.window_handle().window_id())
            .and_then(|hosted| hosted.previous)
    }

    pub(super) fn set_previous(target: AnyWindowHandle, previous: Option<HWND>, cx: &mut App) {
        if let Some(hosted) = cx.global_mut::<Self>().windows.get_mut(&target.window_id()) {
            hosted.previous = previous;
        }
    }
}

pub(super) fn parse_hex_rgb(value: &str) -> Option<u32> {
    let hex = value.trim().strip_prefix('#').unwrap_or(value.trim());
    if hex.len() != 6 {
        return None;
    }
    u32::from_str_radix(hex, 16)
        .ok()
        .map(|rgb| (rgb << 8) | 0xff)
}

fn apply_pane_tokens(cfg: &settings::HostSettings, accent: &str, cx: &mut App) {
    let theme = Theme::global_mut(cx);
    if !cfg.font_family.trim().is_empty() {
        theme.font_family = SharedString::from(cfg.font_family.clone());
    }
    theme.font_size = px(14.);
    theme.mono_font_size = px(12.5);

    // Keep the kit’s single accent edge for mouse and keyboard focus.
    theme.focus_ring = false;
    theme.window_radius = px(8.);
    theme.radius_lg = px(8.);
    theme.radius = px(6.);

    let is_dark = theme.is_dark();
    let white = Hsla::from(rgba(0xfafafaff));
    let black = Hsla::from(rgba(0x09090bff));
    let raw_accent = accent.trim();
    let use_default_monochrome = raw_accent.is_empty()
        || raw_accent.eq_ignore_ascii_case("#fafafa")
        || raw_accent.eq_ignore_ascii_case("#09090b");
    let (primary, primary_fg) = if use_default_monochrome {
        if is_dark {
            (white, black)
        } else {
            (black, white)
        }
    } else if let Some(rgb) = if raw_accent == "system" {
        Some(platform::host::system_accent())
    } else {
        // Preserve legibility on the light glass surface.
        if !is_dark && raw_accent.eq_ignore_ascii_case("#2be4ea") {
            Some(0x00777aff)
        } else {
            parse_hex_rgb(raw_accent)
        }
    } {
        let r = ((rgb >> 24) & 0xff) as f32;
        let g = ((rgb >> 16) & 0xff) as f32;
        let b = ((rgb >> 8) & 0xff) as f32;
        let lum = (0.299 * r + 0.587 * g + 0.114 * b) / 255.0;
        (Hsla::from(rgba(rgb)), if lum > 0.6 { black } else { white })
    } else if is_dark {
        (white, black)
    } else {
        (black, white)
    };

    let (danger, success, warning) = if is_dark {
        (
            Hsla::from(rgba(0xf87171ff)),
            Hsla::from(rgba(0x34d399ff)),
            Hsla::from(rgba(0xfbbf24ff)),
        )
    } else {
        (
            Hsla::from(rgba(0xdc2626ff)),
            Hsla::from(rgba(0x059669ff)),
            Hsla::from(rgba(0xd97706ff)),
        )
    };

    let [
        surface_low,
        surface_mid,
        text1,
        text2,
        stroke,
        window_stroke,
        hover,
        selected,
        switch_track,
    ] = if is_dark {
        [
            0x262629ff, // Pane control fill over the solid backdrop
            0x18181bff, // surface-container (controls, inputs, tab bar)
            0xfafafaff, // on-surface
            0xa1a1aaff, // on-surface-variant
            0x27272aff, // outline-variant
            0x27272aff, // window border
            0x18181bff, // hover
            0x27272aff, // active / selected
            0x3f3f46ff, // unchecked switch track
        ]
    } else {
        [
            0xf4f4f5ff, // surface-container-low
            0xe4e4e7ff, // surface-container
            0x09090bff, // on-surface
            0x52525bff, // on-surface-variant
            0xe4e4e7ff, // outline-variant
            0xd4d4d8ff, // window border
            0xf4f4f5ff, // hover
            0xe4e4e7ff, // active / selected
            0xd4d4d8ff, // unchecked switch track
        ]
    }
    .map(|color| Hsla::from(rgba(color)));

    let colors = &mut theme.colors;
    // The native composition scene supplies both backdrop and tint below the GPUI surface.
    colors.background = Hsla::from(rgba(0));
    colors.title_bar = colors.background;
    colors.sidebar = Hsla::from(rgba(0));
    colors.popover = surface_low;
    colors.list = colors.background;
    colors.table = colors.background;
    colors.group_box = Hsla::from(rgba(if is_dark { 0xffffff12 } else { 0xffffff80 }));

    colors.foreground = text1;
    colors.muted_foreground = text2;
    colors.border = stroke;
    colors.sidebar_border = stroke;
    colors.title_bar_border = stroke;
    colors.status_bar_border = stroke;
    colors.table_row_border = stroke;
    colors.window_border = window_stroke;

    colors.list_hover = hover;
    colors.table_hover = hover;
    colors.secondary_hover = hover;
    colors.button_hover = hover;

    colors.list_active = selected;
    colors.table_active = selected;
    colors.accent = selected;
    colors.tab_active = selected;
    colors.tab_active_foreground = text1;
    colors.tab_foreground = text2;
    colors.tab_bar = surface_mid;
    colors.tab_bar_segmented = surface_mid;

    colors.secondary = surface_mid;
    colors.secondary_foreground = text1;
    colors.button = surface_mid;
    colors.input = text1.opacity(if is_dark { 0.15 } else { 0.18 });
    colors.switch = switch_track;
    colors.switch_thumb = if primary.l > 0.89 { black } else { white };

    colors.primary = primary;
    colors.primary_hover = primary.opacity(0.9);
    colors.primary_active = primary.opacity(0.82);
    colors.primary_foreground = primary_fg;
    colors.button_primary = primary;
    colors.button_primary_hover = primary.opacity(0.9);
    colors.button_primary_active = primary.opacity(0.82);
    colors.button_primary_foreground = primary_fg;
    colors.sidebar_primary = primary;
    colors.sidebar_primary_foreground = primary_fg;
    colors.ring = primary;
    colors.caret = primary;
    colors.progress_bar = primary;
    colors.slider_bar = primary;
    colors.link = primary;
    colors.link_hover = primary.opacity(0.9);
    colors.link_active = primary.opacity(0.82);
    colors.list_active_border = primary;
    colors.table_active_border = primary;
    colors.selection = primary.opacity(0.2);

    colors.danger = danger;
    colors.danger_hover = danger.opacity(0.9);
    colors.danger_active = danger.opacity(0.82);
    colors.button_danger = danger;
    colors.button_danger_hover = danger.opacity(0.9);
    colors.button_danger_active = danger.opacity(0.82);
    colors.success = success;
    colors.success_hover = success.opacity(0.9);
    colors.success_active = success.opacity(0.82);
    colors.button_success = success;
    colors.button_success_hover = success.opacity(0.9);
    colors.button_success_active = success.opacity(0.82);
    colors.warning = warning;
    colors.warning_hover = warning.opacity(0.9);
    colors.warning_active = warning.opacity(0.82);
    colors.button_warning = warning;
    colors.button_warning_hover = warning.opacity(0.9);
    colors.button_warning_active = warning.opacity(0.82);

    theme.tokens = gpui_kit::component::ThemeTokens::from(theme.colors);
}
