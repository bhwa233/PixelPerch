pub(crate) mod card_workspace;
pub(crate) mod chrome;
pub(crate) mod perch;
pub(crate) mod desktop_cards_view;
mod clipboard_host;
mod hotkeys;
mod ipc;
mod launcher_host;
pub(crate) mod note_capsules;
pub(crate) mod note_cards;
pub(crate) mod note_reminders;
mod notes_host;
mod panels;
pub(crate) mod screenshot_cards;
mod screenshot_host;
pub(crate) mod settings_view;
mod tray;
mod tray_menu;

use clipboard_host::start_clipboard;
pub(crate) use hotkeys::reload_app_hotkeys;
use hotkeys::{bind_host_hotkeys, set_hotkey_recording};
pub(crate) use launcher_host::fit_launcher;
use launcher_host::start_launcher;
use notes_host::start_notes;
pub(crate) use panels::{open_translation, open_file_search};
use screenshot_host::{
    edit_screenshot, ensure_screenshots_window, open_screenshot_history, restore_screenshot_cards,
    with_screenshots,
};
pub(crate) use screenshot_host::{recognize_clipboard_image, show_screenshot_window};
use tray::{dispatch_tray_command, start_tray, sync_tray_visibility};
pub(crate) mod window_host;

use crate::{
    clipboard,
    clipboard_panel::{Command, HistoryPanel},
    translation_panel::TranslationPanel,
    file_panel::FilePanel,
    launcher, notes,
    notes::service::Command as NoteCommand,
    notes_panel::NotesPanel,
    platform,
    screenshot_panel::ScreenshotPanel,
    ui, win_v,
};
use gpui_kit::*;
use std::{cell::RefCell, rc::Rc};
use window_host::{Mode, WindowHost};

actions!(pane, [Quit]);

struct ManagedMode(bool);
impl Global for ManagedMode {}

struct LauncherWindow(AnyWindowHandle, WeakEntity<ui::Launcher>);

impl Global for LauncherWindow {}

struct NotesWindow(AnyWindowHandle, WeakEntity<NotesPanel>);
impl Global for NotesWindow {}

struct HostState(crate::settings::HostSettings);
impl Global for HostState {}

struct WindowProbe(bool);
impl Global for WindowProbe {}

#[derive(Default)]
struct PendingUpdate(Option<crate::updates::ReleaseInfo>);
impl Global for PendingUpdate {}

#[derive(Default)]
struct PendingInstall(Option<(std::path::PathBuf, std::path::PathBuf)>);
impl Global for PendingInstall {}

#[derive(Default)]
struct Quitting {
    active: bool,
    note_error: Option<String>,
}
impl Global for Quitting {}

type BackupToRestore = tempfile::TempPath;

struct BackupRestore {
    requested: Option<BackupToRestore>,
    after_exit: Rc<RefCell<Option<BackupToRestore>>>,
}
impl Global for BackupRestore {}

pub(crate) fn pending_update(cx: &App) -> Option<crate::updates::ReleaseInfo> {
    cx.try_global::<PendingUpdate>().and_then(|u| u.0.clone())
}

struct RecentClipboard {
    entry: clipboard::Entry,
    at: std::time::Instant,
}

#[derive(Default)]
struct RecentClipboardSlot(Option<RecentClipboard>);
impl Global for RecentClipboardSlot {}

pub(crate) fn host_settings(cx: &App) -> crate::settings::HostSettings {
    cx.try_global::<HostState>()
        .map(|s| s.0.clone())
        .unwrap_or_default()
}

fn show_launcher(
    window: &mut Window,
    view: &WeakEntity<ui::Launcher>,
    auto_attach: bool,
    cx: &mut App,
) {
    if !platform::visible(window) {
        let hidden_at = WindowHost::launcher_hidden_at(window, cx);
        let _ = view.update(cx, |view, cx| {
            view.prepare_open(hidden_at, window, cx);
            if auto_attach
                && host_settings(cx).module_enabled(crate::settings::ModuleId::Clipboard)
                && let Some(recent) = cx.global::<RecentClipboardSlot>().0.as_ref()
                && recent.at.elapsed()
                    < std::time::Duration::from_secs(view.auto_attach_seconds(cx))
            {
                view.use_clipboard_entry(recent.entry.clone(), false, window, cx);
            }
        });
    }
    WindowHost::show(window, cx);
    let _ = view.update(cx, |view, cx| view.focus(window, cx));
}

fn configure_capture(settings: &crate::settings::HostSettings, cx: &mut App) {
    let enable = settings.prewarm_capture && settings.module_enabled(crate::settings::ModuleId::Screenshots)
        && !cx.global::<WindowProbe>().0;
    crate::screenshots::configure(enable, cx);
    if enable {
        let _ = ensure_screenshots_window(cx);
    }
}

pub(crate) fn apply_host_settings(
    settings: crate::settings::HostSettings,
    queue_sync: bool,
    cx: &mut App,
) -> Result<(), String> {
    use crate::settings::ModuleId;
    let dir = crate::storage::data_directory().map_err(|e| e.to_string())?;
    if queue_sync {
        settings.save(&dir)
    } else {
        settings.save_with_sync(&dir, false)
    }
    .map_err(|e| e.to_string())?;
    crate::i18n::set_language(settings.language);
    cx.refresh_windows();
    cx.set_global(HostState(settings.clone()));
    WindowHost::apply_appearance(&settings, cx);
    let managed = cx.try_global::<ManagedMode>().is_some_and(|m| m.0);
    let tray = sync_tray_visibility(!managed && settings.show_tray_icon, cx);
    card_workspace::refresh_trigger(cx);

    let mut warnings = bind_host_hotkeys(&settings, cx);
    if let Err(error) = tray {
        warnings.push(error);
    }

    configure_capture(&settings, cx);
    if !settings.module_enabled(ModuleId::Screenshots)
        && let Some(ScreenshotWindow(handle, view)) = cx.try_global::<ScreenshotWindow>()
    {
        let (handle, view) = (*handle, view.clone());
        let _ = handle.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| view.stop(cx));
            WindowHost::hide(window, cx, false);
        });
    }

    reload_app_hotkeys(cx);
    if warnings.is_empty() {
        Ok(())
    } else {
        Err(warnings.join("; "))
    }
}

pub(crate) use settings_view::open_translation_settings;

pub(crate) fn open_settings(cx: &mut App) {
    settings_view::open(cx);
}

pub(crate) fn launcher_catalog(cx: &App) -> Option<Entity<ui::Launcher>> {
    cx.try_global::<LauncherWindow>()?.1.upgrade()
}

pub(crate) fn launcher_text(text: String, cx: &mut App) {
    let Some(LauncherWindow(handle, view)) = cx.try_global::<LauncherWindow>() else {
        return;
    };
    let (handle, view) = (*handle, view.clone());
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, cx| {
            if !platform::visible(window) {
                show_launcher(window, &view, false, cx);
            }
            let _ = view.update(cx, |view, cx| view.attach_text(text, window, cx));
        });
    });
}

pub(crate) fn clipboard_over_launcher(cx: &App) -> bool {
    WindowHost::clipboard_over_launcher(cx)
}

pub(crate) fn dismiss_launcher_if_blurred(cx: &mut App) {
    let Some(LauncherWindow(handle, view)) = cx.try_global::<LauncherWindow>() else {
        return;
    };
    let (handle, view) = (*handle, view.clone());
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, cx| {
            let _ = view.update(cx, |view, cx| view.dismiss_if_blurred(window, cx));
        });
    });
}

pub(crate) fn use_launcher_clipboard_entry(
    entry: crate::clipboard::Entry,
    clipboard: &Window,
    cx: &mut App,
) {
    let Some(LauncherWindow(handle, view)) = cx.try_global::<LauncherWindow>() else {
        return;
    };
    let (handle, view) = (*handle, view.clone());
    let previous = WindowHost::previous(clipboard, cx);
    let fill_short_query = clipboard_over_launcher(cx);
    dismiss(clipboard, cx, true);
    cx.defer(move |cx| {
        let _ = handle.update(cx, |_, window, cx| {
            if !platform::visible(window) {
                show_launcher(window, &view, false, cx);
                if let Some(previous) = previous.filter(|&hwnd| hwnd != platform::hwnd(window)) {
                    WindowHost::set_previous(handle, Some(previous), cx);
                }
            }
            let _ = view.update(cx, |view, cx| {
                view.use_clipboard_entry(entry, fill_short_query, window, cx)
            });
        });
    });
}

pub(crate) fn open_clipboard_from_launcher(launcher: &Window, cx: &mut App) {
    let Some(ClipboardWindow(handle, _)) = cx.try_global::<ClipboardWindow>() else {
        return;
    };
    let handle = *handle;
    let previous = WindowHost::previous(launcher, cx);
    WindowHost::hide(launcher, cx, false);
    let _ = handle.update(cx, |_, clipboard, cx| {
        WindowHost::show_from_launcher(clipboard, cx);
        WindowHost::set_previous(handle, previous, cx);
    });
}

pub(crate) fn open_note_from_launcher(id: i64, cx: &mut App) {
    open_note(id, cx);
}

pub(crate) fn refresh_notes_after_sync(cx: &mut App) {
    note_reminders::reschedule(cx);
    let Some(NotesWindow(handle, view)) = cx.try_global::<NotesWindow>() else {
        return;
    };
    let (handle, view) = (*handle, view.clone());
    let _ = handle.update(cx, |_, _, cx| {
        let _ = view.update(cx, |view, cx| view.refresh_after_sync(cx));
    });
}

pub(crate) fn save_attachment_note(
    text: String,
    desktop: bool,
    cx: &mut App,
) -> Result<(), String> {
    let commands = cx.global::<notes_host::NotesService>().commands.clone();
    let (reply, receipt) = async_channel::bounded(1);
    commands
        .try_send(NoteCommand::CreateNote(
            notes::Draft {
                body: text,
                ..Default::default()
            },
            reply,
        ))
        .map_err(|error| error.to_string())?;
    cx.spawn(async move |cx| {
        let result = receipt
            .recv()
            .await
            .map_err(|error| error.to_string())
            .and_then(|result| result.map_err(|error| error.to_string()));
        cx.update(|cx| {
            let result = result.and_then(|note| {
                if desktop {
                    note_cards::display(note, None, None, commands, cx)?;
                }
                Ok(())
            });
            if let Err(error) = result {
                platform::startup_error(error, cx).detach();
            }
        });
    })
    .detach();
    Ok(())
}

pub(crate) fn run_builtin_action(
    action: crate::launcher::commands::PaneBuiltinAction,
    cx: &mut App,
) {
    use crate::launcher::commands::PaneBuiltinAction as A;
    match action {
        A::OpenNotes => {
            if let Some(NotesWindow(handle, _)) = cx.try_global::<NotesWindow>() {
                let handle = *handle;
                let _ = handle.update(cx, |_, window, cx| WindowHost::show(window, cx));
            }
        }
        A::NewDesktopNote => {
            let NotesWindow(_, view) = cx.global::<NotesWindow>();
            if let Some(view) = view.upgrade() {
                let commands = view.read(cx).card_commands();
                if let Err(error) = note_cards::new_draft(commands, None, String::new(), cx) {
                    platform::startup_error(error, cx).detach();
                }
            }
        }
        A::OpenClipboard => {
            if let Some(ClipboardWindow(handle, _)) = cx.try_global::<ClipboardWindow>() {
                let handle = *handle;
                let _ = handle.update(cx, |_, window, cx| WindowHost::show(window, cx));
            }
        }
        A::OpenSettings => open_settings(cx),
        A::OpenLauncher => {
            let LauncherWindow(handle, view) = cx.global::<LauncherWindow>();
            let (handle, view) = (*handle, view.clone());
            let _ = handle.update(cx, |_, window, cx| show_launcher(window, &view, true, cx));
        }
        A::DesktopCardsOverview => desktop_cards_view::open_overview(cx),
        A::CardDesktop => card_workspace::open(cx),
        A::CaptureScreenshot => {
            with_screenshots(cx, |view, window, cx| view.capture(None, window, cx))
        }
        A::ScreenshotHistory => open_screenshot_history(cx),
        A::OpenDictionary => open_translation(None, cx),
    }
}

struct ClipboardWindow(AnyWindowHandle, WeakEntity<HistoryPanel>);
impl Global for ClipboardWindow {}

fn report_note_error(error: String, cx: &mut App) {
    if let Some(NotesWindow(_, view)) = cx.try_global::<NotesWindow>() {
        let view = view.clone();
        let _ = view.update(cx, |view, cx| view.card_error(error, cx));
    }
}

fn open_note(id: i64, cx: &mut App) {
    if note_cards::focus(id, cx) {
        return;
    }
    open_note_manager(id, cx);
}

fn open_note_manager(id: i64, cx: &mut App) {
    if cx.global::<NotesWindow>().1.upgrade().is_none()
        && let Err(error) = start_notes(cx)
    {
        platform::startup_error(error, cx).detach();
        return;
    }
    let NotesWindow(handle, view) = cx.global::<NotesWindow>();
    let (handle, view) = (*handle, view.clone());
    let _ = handle.update(cx, |_, window, cx| {
        WindowHost::show(window, cx);
        let _ = view.update(cx, |view, cx| view.open_note(id, window, cx));
    });
}

struct FileSearchWindow(AnyWindowHandle, WeakEntity<FilePanel>);

impl Global for FileSearchWindow {}

struct TranslationWindow(AnyWindowHandle, WeakEntity<TranslationPanel>);

impl Global for TranslationWindow {}

struct ScreenshotWindow(AnyWindowHandle, WeakEntity<ScreenshotPanel>);

impl Global for ScreenshotWindow {}

fn dispatch_ipc(command: ipc::IpcCommand, cx: &mut App) {
    use crate::launcher::commands::PaneBuiltinAction as A;
    use ipc::IpcCommand as C;
    match command {
        C::OpenLauncher => run_builtin_action(A::OpenLauncher, cx),
        C::OpenClipboard => run_builtin_action(A::OpenClipboard, cx),
        C::OpenNotes => run_builtin_action(A::OpenNotes, cx),
        C::NewDesktopNote => run_builtin_action(A::NewDesktopNote, cx),
        C::OpenDictionary => open_translation(None, cx),
        C::OpenScreenshots => open_screenshot_history(cx),
        C::StartCapture => run_builtin_action(A::CaptureScreenshot, cx),
        C::OpenSettings => settings_view::open(cx),
        C::OpenSyncSettings => settings_view::open_sync(cx),
        C::OpenDesktopCards => desktop_cards_view::open_overview(cx),
        C::SetTheme { mode, tint, accent, solid } => {
            let island = perch::IslandPalette { mode, tint, accent, solid };
            if cx.try_global::<perch::IslandPalette>() != Some(&island) {
                cx.set_global(island);
                let settings = host_settings(cx);
                if settings.follow_island {
                    WindowHost::apply_appearance(&settings, cx);
                }
                cx.refresh_windows();
            }
        }
        C::Settings { request, reply } => settings_view::unified::handle(request, reply, cx),
        C::Quit => {
            request_quit(cx);
        }
    }
}

pub fn run(
    hidden: bool,
    window_probe: bool,
    managed: bool,
    parent_pid: Option<u32>,
    restore_notice: Option<String>,
) -> Option<BackupToRestore> {
    let initial_host = match crate::storage::data_directory()
        .map_err(Into::into)
        .and_then(|directory| crate::settings::HostSettings::read(&directory))
    {
        Ok(settings) => settings,
        Err(error) => {
            platform::show_startup_message(format!("Could not load spark233 settings: {error}"));
            return None;
        }
    };
    let restored_on_exit = Rc::new(RefCell::new(None));
    let after_exit = restored_on_exit.clone();
    gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .run(move |cx| {
            gpui_kit::init(cx);
            ui::bind_keys(cx);
            crate::i18n::set_language(initial_host.language);
            cx.set_global(HostState(initial_host.clone()));
            cx.set_global(ManagedMode(managed));
            cx.set_global(WindowProbe(window_probe));
            cx.set_global(RecentClipboardSlot::default());
            hotkeys::install(cx);
            cx.set_global(PendingUpdate::default());
            cx.set_global(PendingInstall::default());
            cx.set_global(BackupRestore {
                requested: None,
                after_exit,
            });
            cx.bind_keys([
                KeyBinding::new("ctrl-q", Quit, None),
                KeyBinding::new(
                    "shift-enter",
                    crate::file_panel::DialogShiftEnter,
                    Some("PaneDialogFiles"),
                ),
            ]);
            WindowHost::install(cx);
            WindowHost::apply_appearance(&initial_host, cx);
            note_cards::install(cx);
            cx.set_global(Quitting::default());
            let started = (|| {
                let launcher = start_launcher(cx)?;
                desktop_cards_view::install(launcher.0, cx)?;
                card_workspace::install(launcher.0, cx)?;
                let clipboard = start_clipboard(window_probe, cx)?;
                cx.set_global(ClipboardWindow(clipboard.0, clipboard.1.clone()));
                let notes = start_notes(cx)?;
                note_reminders::install(notes.0, cx)?;
                if let Err(error) = note_capsules::install(cx) {
                    platform::startup_error(error, cx).detach();
                }
                screenshot_cards::install(cx);
                restore_screenshot_cards(launcher.0, cx);
                if window_probe {
                    ensure_screenshots_window(cx)?;
                    start_card_probe(cx)?;
                }
                // Windows can refuse an occupied shortcut. Keep the other modules usable
                // and report failed registrations after startup so the user can rebind them.
                let warnings = bind_host_hotkeys(&initial_host, cx);
                if !warnings.is_empty() && !managed {
                    platform::startup_error(warnings.join("\n"), cx).detach();
                }
                start_tray(
                    launcher.0,
                    !managed && (initial_host.show_tray_icon || window_probe),
                    cx,
                )?;
                configure_capture(&initial_host, cx);
                let ipc_rx = ipc::start(managed.then_some(parent_pid).flatten());
                let ipc_task = cx.spawn(async move |cx| {
                    while let Ok(cmd) = ipc_rx.recv().await {
                        cx.update(|cx| dispatch_ipc(cmd, cx));
                    }
                });
                WindowHost::hold(launcher.0, ipc_task, cx);
                if !managed && !window_probe && initial_host.update.auto_update {
                    let mirror = initial_host.update.mirror_url.clone();
                    let check =
                        cx.background_spawn(
                            async move { crate::updates::check_latest(&mirror).await },
                        );
                    let task = cx.spawn(async move |cx| match check.await {
                        Ok(Some(info)) => cx.update(|cx| cx.set_global(PendingUpdate(Some(info)))),
                        Ok(None) => {}
                        Err(error) => eprintln!("Update check failed: {error}"),
                    });
                    WindowHost::hold(launcher.0, task, cx);
                }
                cx.on_action(|_: &Quit, cx| {
                    cx.defer(|cx| {
                        request_quit(cx);
                    });
                });
                if let Some(message) = restore_notice {
                    settings_view::show_backup_status(message, cx);
                }
                if !hidden {
                    launcher
                        .0
                        .update(cx, |_, window, cx| {
                            show_launcher(window, &launcher.1, true, cx);
                        })
                        .map_err(|error| error.to_string())?;
                }
                Ok::<_, String>(())
            })();
            if let Err(error) = started {
                if let Some(LauncherWindow(window, _)) = cx.try_global::<LauncherWindow>() {
                    WindowHost::rebind_hotkey(*window, None, None, cx);
                }
                let dialog = platform::startup_error(error, cx);
                cx.spawn(async move |cx| {
                    dialog.await;
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
    restored_on_exit.take()
}

fn request_quit(cx: &mut App) -> bool {
    if cx.global::<Quitting>().active {
        return false;
    }
    cx.global_mut::<Quitting>().active = true;
    let clipboard = cx.global::<ClipboardWindow>();
    let notes = cx.global::<NotesWindow>();
    flush_before_quit(
        (clipboard.0, clipboard.1.clone()),
        (notes.0, notes.1.clone()),
        cx,
    );
    true
}

pub(crate) fn recover_after_failed_quit(cx: &mut App) {
    if !cx.global::<Quitting>().active {
        return;
    }
    *cx.global_mut::<Quitting>() = Quitting::default();
    cancel_pending_install(cx);
    cx.global_mut::<BackupRestore>().requested = None;
    settings_view::mark_quit_aborted(crate::i18n::tr("已取消退出", "Exit cancelled").into(), cx);
}

pub(crate) fn cancel_pending_install(cx: &mut App) {
    if cx.has_global::<PendingInstall>() {
        cx.global_mut::<PendingInstall>().0 = None;
    }
}

pub(crate) fn request_update_install(
    staged: std::path::PathBuf,
    directory: std::path::PathBuf,
    cx: &mut App,
) -> Result<(), String> {
    if cx.global::<Quitting>().active
        || cx.global::<PendingInstall>().0.is_some()
        || cx.global::<BackupRestore>().requested.is_some()
    {
        return Err("An exit or update is already in progress".into());
    }
    if !cx.has_global::<ClipboardWindow>() || !cx.has_global::<NotesWindow>() {
        return Err("Application is not ready to exit".into());
    }
    cx.global_mut::<PendingInstall>().0 = Some((staged, directory));
    cx.defer(move |cx| {
        if !request_quit(cx) {
            cancel_pending_install(cx);
        }
    });
    Ok(())
}

pub(crate) fn request_backup_restore(backup: BackupToRestore, cx: &mut App) -> Result<(), String> {
    if cx.global::<Quitting>().active
        || cx.global::<PendingInstall>().0.is_some()
        || cx.global::<BackupRestore>().requested.is_some()
    {
        return Err("An exit or restart is already in progress".into());
    }
    if !cx.has_global::<ClipboardWindow>() || !cx.has_global::<NotesWindow>() {
        return Err("Application is not ready to exit".into());
    }
    cx.global_mut::<BackupRestore>().requested = Some(backup);
    cx.defer(move |cx| {
        if !request_quit(cx) {
            cx.global_mut::<BackupRestore>().requested = None;
        }
    });
    Ok(())
}

fn flush_launcher_before_quit(cx: &mut App) {
    let model = launcher_catalog(cx)
        .expect("launcher is initialized before notes")
        .read(cx)
        .model();
    model.update(cx, |list, cx| list.flush_for_quit(cx));
}

pub(crate) fn finish_quit(cx: &mut App) {
    let install = cx.global_mut::<PendingInstall>().0.take();
    if let Some((staged, directory)) = install
        && let Err(error) = crate::updates::launch_staged_update(&staged, &directory)
    {
        recover_after_failed_quit(cx);
        platform::startup_error(format!("Could not start update: {error}"), cx).detach();
        return;
    }
    let restore = cx.global_mut::<BackupRestore>();
    restore.after_exit.replace(restore.requested.take());
    cx.quit();
}

fn flush_before_quit(
    (clipboard_window, clipboard): (AnyWindowHandle, WeakEntity<HistoryPanel>),
    (notes_window, notes): (AnyWindowHandle, WeakEntity<NotesPanel>),
    cx: &mut App,
) {
    card_workspace::flush_notes(cx);
    let drafts = note_cards::drafts(cx);
    let receipt = clipboard_window
        .update(cx, |_, _, cx| {
            clipboard.update(cx, |view, cx| view.flush_for_quit(cx))
        })
        .map_err(|error| error.to_string())
        .and_then(|result| result.map_err(|error| error.to_string()))
        .and_then(|result| result.map_err(|error| error.to_string()));
    cx.spawn(async move |cx| {
        let result = async {
            let saves = note_cards::flush_for_quit(drafts).await;
            receipt.map_err(std::io::Error::other)?.recv().await??;
            saves?;
            Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
        }
        .await;
        if let Err(error) = result {
            cx.update(recover_after_failed_quit);
            let _ = clipboard_window.update(cx, |_, window, cx| {
                if !platform::visible(window) {
                    WindowHost::show(window, cx);
                }
                let _ = clipboard.update(cx, |view, cx| view.quit_error(error.to_string(), cx));
            });
        } else if cx.update(|cx| cx.global::<Quitting>().active) {
            let requested = notes_window.update(cx, |_, window, cx| {
                notes.update(cx, |view, cx| view.request_quit(window, cx))
            });
            if !requested.is_ok_and(|result| result.is_ok()) {
                cx.update(|cx| {
                    recover_after_failed_quit(cx);
                    platform::startup_error("Could not save notes before exiting".to_owned(), cx)
                        .detach();
                });
            }
        }
    })
    .detach();
}

pub(crate) fn dismiss(window: &Window, cx: &mut App, restore: bool) {
    WindowHost::hide(window, cx, restore);
    card_workspace::dismiss_if_workspace(window, cx);
}

pub(crate) fn show_notes(window: &mut Window, cx: &mut App) {
    WindowHost::show(window, cx);
}

pub(crate) fn begin_clipboard_paste(
    window: &Window,
    content: platform::clipboard::Paste,
    cx: &mut App,
) -> std::io::Result<platform::PasteTarget> {
    WindowHost::begin_paste(window, content, cx)
}

pub(crate) fn clipboard_has_paste_focus(window: &Window, cx: &mut App) -> bool {
    platform::has_foreground(window)
        || (WindowHost::panel_keys(window, cx).is_some_and(|keys| keys.owns_route())
            && clipboard_target_is_foreground(window, cx))
}

pub(crate) fn clipboard_target_is_foreground(window: &Window, cx: &App) -> bool {
    WindowHost::previous(window, cx) == Some(platform::foreground())
}

pub(crate) fn engage_clipboard(window: &mut Window, cx: &mut App, replay: bool) {
    if !WindowHost::panel_keys(window, cx).is_some_and(|keys| keys.owns_route()) {
        return;
    }
    let activated = platform::engage_popup(window);
    if let Some(keys) = WindowHost::panel_keys(window, cx) {
        if replay && activated {
            keys.replay();
        } else {
            keys.end();
        }
    }
    if !activated {
        window.activate_window();
    }
}

pub(crate) fn close_probe(window: &mut Window, cx: &mut App) {
    WindowHost::hide(window, cx, true);
    window.remove_window();
}

fn start_card_probe(cx: &mut App) -> Result<(), String> {
    let mut card = Bounds::centered(None, size(px(245.), px(124.)), cx);
    if let Some(display) = cx.primary_display() {
        let work = display.visible_bounds();
        card.origin = point(
            work.origin.x + work.size.width - card.size.width - px(20.),
            work.origin.y + px(20.),
        );
    }
    WindowHost::open(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(card)),
            titlebar: None,
            kind: WindowKind::PopUp,
            show: true,
            is_resizable: false,
            window_background: WindowBackgroundAppearance::MicaBackdrop,
            ..Default::default()
        },
        Mode::Card,
        cx,
        |window, cx| {
            window.set_window_title("spark233 Desktop Card Preview");
            cx.new(|_| ui::CardProbe)
        },
    )?;
    Ok(())
}
