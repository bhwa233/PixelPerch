use super::{Mode, WindowHost};
use crate::{
    notes,
    notes::service::{CardNote, Command},
    notes_panel::{AUTOSAVE_DELAY, HISTORY_INTERVAL},
    platform,
    platform::desktop_trigger::{Event, Trigger},
    screenshots,
    settings::ModuleId,
    storage,
};
use gpui_kit::assets::IconName;
use gpui_kit::base::Disableable;
use gpui_kit::component::{
    ActiveTheme,
    button::{Button, ButtonVariants},
    input::{InputEvent, Textarea, TextareaState},
    menu::{DropdownMenu, PopupMenuItem},
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, fs, io, time::Instant};
use windows_sys::Win32::{
    Foundation::{HWND, POINT},
    UI::WindowsAndMessaging::{GetClassNameW, GetWindowThreadProcessId, IsWindowVisible},
};

#[derive(Default)]
struct Runtime {
    trigger: Option<Trigger>,
    window: Option<(AnyWindowHandle, WeakEntity<Workspace>)>,
    paste_source: Option<PasteSource>,
}
impl Global for Runtime {}

#[derive(Clone, Copy)]
struct PasteSource {
    window: HWND,
    process: u32,
}

impl PasteSource {
    fn capture(window: HWND) -> Option<Self> {
        if window.is_null() {
            return None;
        }
        let mut process = 0;
        unsafe { GetWindowThreadProcessId(window, &mut process) };
        if process == 0 || process == std::process::id() {
            return None;
        }
        let mut class = [0u16; 64];
        let len = unsafe { GetClassNameW(window, class.as_mut_ptr(), class.len() as i32) };
        let class = String::from_utf16_lossy(&class[..len as usize]);
        // Like the legacy card desktop, only accept a source application window.
        (!class.is_empty()
            && !matches!(
                class.as_str(),
                "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
            ))
        .then_some(Self { window, process })
    }

    fn resolve(self) -> Option<HWND> {
        let mut process = 0;
        unsafe { GetWindowThreadProcessId(self.window, &mut process) };
        (process == self.process && unsafe { IsWindowVisible(self.window) } != 0)
            .then_some(self.window)
    }
}

pub(super) fn install(launcher: AnyWindowHandle, cx: &mut App) -> Result<(), String> {
    let probe = cx.global::<super::WindowProbe>().0;
    cx.set_global(Runtime::default());
    if probe {
        return Ok(());
    }
    let (trigger, events) = launcher
        .update(cx, |_, window, _| Trigger::install(platform::hwnd(window)))
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    cx.global_mut::<Runtime>().trigger = Some(trigger);
    refresh_trigger(cx);
    let listener = cx.spawn(async move |cx| {
        while let Ok(event) = events.recv().await {
            cx.update(|cx| match event {
                Event::Open(point) => queue_open(Some(point), None, cx),
                Event::Refresh => {
                    refresh_trigger(cx);
                    let Some((handle, _)) = &cx.global::<Runtime>().window else {
                        return;
                    };
                    let handle = *handle;
                    let _ = handle.update(cx, |_, window, cx| {
                        let result = (|| {
                            let area = platform::work_area(platform::hwnd(window) as usize)
                                .ok_or_else(|| {
                                    io::Error::other(
                                        "Could not identify the card desktop work area",
                                    )
                                })?;
                            if platform::fit_workspace_client(window, area)? {
                                window.bounds_changed(cx);
                            }
                            Ok::<_, io::Error>(())
                        })();
                        if let Err(error) = result {
                            platform::startup_error(error.to_string(), cx).detach();
                        }
                    });
                }
            });
        }
    });
    WindowHost::hold(launcher, listener, cx);
    cx.on_window_closed(|cx, window| {
        let runtime = cx.global_mut::<Runtime>();
        if runtime
            .window
            .as_ref()
            .is_some_and(|(handle, _)| handle.window_id() == window)
        {
            runtime.window = None;
            runtime.paste_source = None;
            refresh_trigger(cx);
        }
    })
    .detach();
    cx.on_app_quit(|cx| {
        cx.global_mut::<Runtime>().trigger = None;
        std::future::ready(())
    })
    .detach();
    Ok(())
}

pub(super) fn refresh_trigger(cx: &mut App) {
    let enabled = super::host_settings(cx).show_card_desktop_trigger;
    let runtime = cx.global_mut::<Runtime>();
    if let Some(trigger) = runtime.trigger.as_mut()
        && let Err(error) = trigger.refresh(enabled && runtime.window.is_none())
    {
        eprintln!("Could not refresh the desktop card trigger: {error}");
    }
}

pub(super) fn open(cx: &mut App) {
    queue_open(None, PasteSource::capture(platform::foreground()), cx);
}

pub(crate) fn open_from_launcher(window: &Window, cx: &mut App) {
    let source = WindowHost::previous(window, cx).and_then(PasteSource::capture);
    WindowHost::hide(window, cx, false);
    queue_open(None, source, cx);
}

pub(super) fn paste_target(window: &Window, cx: &App) -> Option<Option<HWND>> {
    let runtime = cx.try_global::<Runtime>()?;
    let (handle, _) = runtime.window.as_ref()?;
    (handle.window_id() == window.window_handle().window_id())
        .then(|| runtime.paste_source.and_then(PasteSource::resolve))
}

fn queue_open(point: Option<POINT>, source: Option<PasteSource>, cx: &mut App) {
    cx.defer(move |cx| {
        if let Err(error) = show(point, source, cx) {
            platform::startup_error(error, cx).detach();
        }
    });
}

fn show(point: Option<POINT>, source: Option<PasteSource>, cx: &mut App) -> Result<(), String> {
    if let Some((window, _)) = &cx.global::<Runtime>().window {
        let window = *window;
        return window
            .update(cx, |_, window, cx| WindowHost::show(window, cx))
            .map_err(|error| error.to_string());
    }
    let monitor = match point {
        Some(point) => platform::host::monitor_at(point),
        None => platform::host::cursor_monitor(),
    };
    // The Win32 virtual screen origin belongs to the primary monitor when no cursor is
    // attached to this desktop, as on non-interactive Windows desktops.
    let monitor = monitor
        .or_else(|| platform::host::monitor_at(POINT::default()))
        .ok_or("Could not identify the card desktop display")?;
    let area = monitor.work;
    let display = cx
        .displays()
        .into_iter()
        .find(|display| display.id() == monitor.display)
        .ok_or("The card desktop display is unavailable")?;
    let layout = Layout::read().map_err(|error| error.to_string())?;
    let catalog = Item::catalog(cx).map_err(|error| error.to_string())?;
    let options = WindowOptions {
        display_id: Some(display.id()),
        window_bounds: Some(WindowBounds::Windowed(display.visible_bounds())),
        kind: WindowKind::PopUp,
        titlebar: None,
        // Apply GPUI's initial placement during creation so activation cannot
        // replace the client-area adjustment below with the original frame.
        show: true,
        is_resizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let mut positioned = Ok(());
    let (handle, view) = WindowHost::open(options, Mode::Activate, cx, |window, cx| {
        window.set_window_title("spark233 Card Desktop");
        positioned = platform::fit_workspace_client(window, area).map(|moved| {
            if moved {
                window.bounds_changed(cx);
            }
        });
        cx.new(|cx| Workspace::new(layout, catalog, window, cx))
    })?;
    if let Err(error) = positioned {
        let _ = handle.update(cx, |_, window, cx| close(window, cx));
        return Err(error.to_string());
    }
    handle
        .update(cx, |_, window, cx| {
            window.on_window_should_close(cx, |window, cx| {
                close(window, cx);
                false
            });
            window.activate_window();
            let focus = view.read(cx).focus.clone();
            focus.focus(window, cx);
        })
        .map_err(|error| error.to_string())?;
    let runtime = cx.global_mut::<Runtime>();
    runtime.window = Some((handle, view.downgrade()));
    runtime.paste_source = source;
    refresh_trigger(cx);
    Ok(())
}

fn close(window: &mut Window, cx: &mut App) {
    flush_notes(cx);
    WindowHost::hide(window, cx, true);
    window.remove_window();
}

pub(super) fn close_active(cx: &mut App) {
    if let Some((handle, _)) = cx
        .try_global::<Runtime>()
        .and_then(|runtime| runtime.window.as_ref())
    {
        let handle = *handle;
        let _ = handle.update(cx, |_, window, cx| close(window, cx));
    }
}

pub(super) fn dismiss_if_workspace(window: &Window, cx: &mut App) {
    let handle = window.window_handle();
    if cx
        .try_global::<Runtime>()
        .and_then(|runtime| runtime.window.as_ref())
        .is_some_and(|(workspace, _)| workspace.window_id() == handle.window_id())
    {
        flush_notes(cx);
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.remove_window());
        });
    }
}

pub(super) fn flush_notes(cx: &mut App) {
    let workspace = cx
        .global::<Runtime>()
        .window
        .as_ref()
        .map(|(_, view)| view.clone());
    if let Some(workspace) = workspace {
        let _ = workspace.update(cx, |view, cx| {
            for note in view.note_editors.values() {
                note.update(cx, |note, cx| note.save(cx));
            }
        });
    }
}

#[derive(Clone)]
enum Item {
    Clipboard,
    Note(notes::Note),
    Screenshot(screenshots::Image),
}

impl Item {
    fn catalog(cx: &App) -> crate::storage::Result<BTreeMap<String, Self>> {
        let mut catalog = BTreeMap::from([
            ("clipboard".to_owned(), Self::Clipboard),
        ]);
        let data = crate::storage::data_directory()?;
        let settings = super::host_settings(cx);
        if settings.module_enabled(ModuleId::Notes) {
            let db = notes::open(&data.join("notes.sqlite3"))?;
            for note in notes::list(&db, false)? {
                catalog.insert(format!("note:{}", note.id), Self::Note(note));
            }
        }
        if settings.module_enabled(ModuleId::Screenshots) {
            for image in screenshots::history(&data)? {
                catalog.insert(format!("screenshot:{}", image.id), Self::Screenshot(image));
            }
        }
        Ok(catalog)
    }

    fn name(&self) -> String {
        match self {
            Self::Clipboard => crate::i18n::tr("剪贴板历史", "Clipboard history").into(),
            Self::Note(note) if note.draft.title.is_empty() => {
                crate::i18n::tr_format!("便签 #{}", "Note #{}", note.id)
            }
            Self::Note(note) => note.draft.title.clone(),
            Self::Screenshot(image) => crate::i18n::tr_format!(
                "截图 {}",
                "Screenshot {}",
                &image.id[..image.id.len().min(8)]
            ),
        }
    }

    fn module(&self) -> ModuleId {
        match self {
            Self::Clipboard => ModuleId::Clipboard,
            Self::Note(_) => ModuleId::Notes,
            Self::Screenshot(_) => ModuleId::Screenshots,
        }
    }

    fn dimensions(&self) -> Size<Pixels> {
        match self {
            Self::Clipboard => size(px(540.), px(460.)),
            Self::Note(_) => size(px(315.), px(255.)),
            Self::Screenshot(image) => size(px(image.width as f32), px(image.height as f32 + 30.)),
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Position {
    x: f32,
    y: f32,
    #[serde(default)]
    folded: bool,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(transparent)]
struct Layout(BTreeMap<String, Position>);

impl Layout {
    fn read() -> crate::storage::Result<Self> {
        match fs::read(crate::storage::data_directory()?.join("card-workspace.json")) {
            Ok(bytes) => {
                let mut layout: Self = serde_json::from_slice(&bytes)?;
                layout.0.remove("traffic");
                Ok(layout)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    fn save(&self) -> crate::storage::Result<()> {
        let data = crate::storage::data_directory()?;
        fs::create_dir_all(&data)?;
        storage::write_atomic(
            &data.join("card-workspace.json"),
            &serde_json::to_vec_pretty(self)?,
        )?;
        Ok(())
    }
}

struct Workspace {
    layout: Layout,
    catalog: BTreeMap<String, Item>,
    tools: BTreeMap<String, AnyView>,
    note_editors: BTreeMap<String, Entity<WorkspaceNote>>,
    order: Vec<String>,
    focus: FocusHandle,
    hidden: bool,
    drag: Option<(String, Point<Pixels>)>,
    error: Option<String>,
    creating_note: bool,
}

impl Workspace {
    fn new(
        layout: Layout,
        catalog: BTreeMap<String, Item>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        let order = layout.0.keys().cloned().collect();
        let mut view = Self {
            layout,
            catalog,
            tools: BTreeMap::new(),
            note_editors: BTreeMap::new(),
            order,
            focus,
            hidden: false,
            drag: None,
            error: None,
            creating_note: false,
        };
        view.update_tools(window, cx);
        cx.observe_global_in::<super::HostState>(window, |view, window, cx| {
            view.update_tools(window, cx);
            cx.notify();
        })
        .detach();
        view
    }

    fn update_tools(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let settings = super::host_settings(cx);
        for (key, item) in &mut self.catalog {
            let active = self.layout.0.contains_key(key) && settings.module_enabled(item.module());
            if active && !self.tools.contains_key(key) {
                let entity = match item {
                    Item::Clipboard => {
                        let super::ClipboardWindow(handle, view) =
                            cx.global::<super::ClipboardWindow>();
                        let (handle, view) = (*handle, view.clone());
                        let Some(view) = view.upgrade() else { continue };
                        let _ =
                            handle.update(cx, |_, window, cx| WindowHost::hide(window, cx, false));
                        view.update(cx, |view, cx| view.cancel_paste(cx));
                        view.into()
                    }
                    Item::Note(note) => {
                        let editor = cx.new(|cx| WorkspaceNote::new(note, window, cx));
                        self.note_editors.insert(key.clone(), editor.clone());
                        editor.into()
                    }
                    Item::Screenshot(image) => cx.new(|_| ScreenshotCard(image.clone())).into(),
                };
                self.tools.insert(key.clone(), entity);
            } else if !active {
                if let Item::Note(document) = item
                    && let Some(editor) = self.note_editors.remove(key)
                {
                    document.draft.body = editor.read(cx).body.read(cx).value().to_string();
                    editor.update(cx, |note, cx| note.save(cx));
                }
                self.tools.remove(key);
            }
        }
    }

    fn finish_change(&mut self, cx: &mut Context<Self>) {
        self.error = self.layout.save().err().map(|error| error.to_string());
        cx.notify();
    }

    fn bring_forward(&mut self, key: &str) {
        self.order.retain(|entry| entry != key);
        self.order.push(key.to_owned());
    }

    fn add(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let offset = 24. * self.layout.0.len() as f32;
        self.layout.0.entry(key.to_owned()).or_insert(Position {
            x: 16. + offset,
            y: 72. + offset,
            folded: false,
        });
        self.bring_forward(key);
        self.hidden = false;
        self.update_tools(window, cx);
        self.finish_change(cx);
    }

    fn create_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(panel) = cx.global::<super::NotesWindow>().1.upgrade() else {
            self.error = Some("The notes service is unavailable".into());
            cx.notify();
            return;
        };
        let commands = panel.read(cx).card_commands();
        let (reply, response) = async_channel::bounded(1);
        if let Err(error) = commands.try_send(Command::CreateNote(Default::default(), reply)) {
            self.error = Some(error.to_string());
            cx.notify();
            return;
        }
        self.creating_note = true;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result: crate::storage::Result<notes::Note> = response
                .recv()
                .await
                .map_err(Into::into)
                .and_then(|reply| reply);
            let _ = view.update_in(cx, |view, window, cx| {
                view.creating_note = false;
                match result {
                    Ok(note) => {
                        let key = format!("note:{}", note.id);
                        view.catalog.insert(key.clone(), Item::Note(note));
                        view.add(&key, window, cx);
                        if let Some(editor) = view.note_editors.get(&key) {
                            let body = editor.read(cx).body.clone();
                            body.update(cx, |body, cx| body.focus(window, cx));
                        }
                    }
                    Err(error) => view.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn placement(&self, key: &str, surface: Size<Pixels>) -> Bounds<Pixels> {
        let position = self.layout.0[key];
        let preferred = if position.folded {
            size(px(200.), px(32.))
        } else {
            self.catalog[key].dimensions()
        };
        let width = preferred.width.min(surface.width);
        let height = preferred.height.min((surface.height - px(60.)).max(px(0.)));
        Bounds {
            origin: point(
                px(position.x).clamp(px(0.), surface.width - width),
                px(position.y).clamp(px(60.).min(surface.height), surface.height - height),
            ),
            size: size(width, height),
        }
    }

    fn move_tool(&mut self, key: &str, target: Point<Pixels>, surface: Size<Pixels>) {
        let size = self.placement(key, surface).size;
        if let Some(position) = self.layout.0.get_mut(key) {
            position.x = f32::from(target.x.clamp(px(0.), surface.width - size.width));
            position.y = f32::from(
                target
                    .y
                    .clamp(px(60.).min(surface.height), surface.height - size.height),
            );
        }
    }
}

struct WorkspaceNote {
    id: i64,
    body: Entity<TextareaState>,
    submitted: String,
    checkpoint: Option<Instant>,
    delay: Option<Task<()>>,
    error: Option<String>,
    _change: Subscription,
}

impl WorkspaceNote {
    fn new(note: &notes::Note, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let body = super::note_cards::editor(note.id, cx).unwrap_or_else(|| {
            cx.new(|cx| {
                let mut editor =
                    TextareaState::new(window, cx).placeholder(crate::i18n::tr("便签", "Note"));
                editor.set_value(note.draft.body.clone(), window, cx);
                editor
            })
        });
        let change = cx.subscribe(&body, |note: &mut Self, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let delay = cx.background_executor().timer(AUTOSAVE_DELAY);
                note.delay = Some(cx.spawn(async move |view, cx| {
                    delay.await;
                    let _ = view.update(cx, |note, cx| note.save(cx));
                }));
            }
        });
        Self {
            id: note.id,
            body,
            submitted: note.draft.body.clone(),
            checkpoint: None,
            delay: None,
            error: None,
            _change: change,
        }
    }

    fn save(&mut self, cx: &mut Context<Self>) {
        self.delay = None;
        let body = self.body.read(cx).value().to_string();
        if body == self.submitted {
            return;
        }
        let Some(panel) = cx.global::<super::NotesWindow>().1.upgrade() else {
            self.error = Some("The notes service is unavailable".into());
            cx.notify();
            return;
        };
        let commands = panel.read(cx).card_commands();
        let checkpoint = self
            .checkpoint
            .is_none_or(|at| at.elapsed() >= HISTORY_INTERVAL);
        let (reply, response) = async_channel::bounded(1);
        if let Err(error) = commands.try_send(Command::CardBody(
            CardNote::Saved(self.id),
            None,
            body.clone(),
            checkpoint,
            None,
            reply,
        )) {
            self.error = Some(error.to_string());
            cx.notify();
            return;
        }
        let previous = std::mem::replace(&mut self.submitted, body.clone());
        cx.spawn(async move |view, cx| {
            let result: crate::storage::Result<Option<i64>> = response
                .recv()
                .await
                .map_err(Into::into)
                .and_then(|response| response);
            let _ = view.update(cx, |note, cx| {
                match result {
                    Ok(_) if checkpoint => note.checkpoint = Some(Instant::now()),
                    Ok(_) => {}
                    Err(error) if note.submitted == body => {
                        note.submitted = previous;
                        note.error = Some(error.to_string());
                        cx.notify();
                        return;
                    }
                    Err(_) => return,
                }
                note.error = None;
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for WorkspaceNote {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .p_2()
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .child(crate::field_style::hover(&self.body, Textarea::new(&self.body).size_full())),
            )
            .when_some(self.error.clone(), |card, error| {
                card.child(div().text_sm().child(error))
            })
    }
}

struct ScreenshotCard(screenshots::Image);

impl Render for ScreenshotCard {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        img(self.0.path.clone())
            .size_full()
            .object_fit(ObjectFit::Contain)
    }
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let surface = window.viewport_size();
        let cfg = super::host_settings(cx);
        let background = cx.theme().background;
        let border = cx.theme().border;
        let quick_tools: Vec<_> = ["clipboard"]
            .into_iter()
            .filter_map(|key| {
                self.catalog
                    .get(key)
                    .filter(|item| cfg.module_enabled(item.module()))
                    .map(|item| (key, item.name()))
            })
            .collect();
        let available: Vec<_> = self
            .catalog
            .iter()
            .filter(|(key, item)| {
                key.as_str() != "clipboard"
                    && cfg.module_enabled(item.module())
            })
            .map(|(key, item)| (key.clone(), item.name()))
            .collect();
        let workspace = cx.weak_entity();
        let cards: Vec<_> = self
            .order
            .iter()
            .filter(|_| !self.hidden)
            .filter_map(|key| {
                self.tools.get(key).map(|view| {
                    (
                        key.clone(),
                        self.catalog[key].clone(),
                        self.placement(key, surface),
                        self.layout.0[key].folded,
                        view.clone(),
                    )
                })
            })
            .collect();
        let move_drag = cx.listener(move |view, event: &MouseMoveEvent, _, cx| {
            if let Some((key, offset)) = view.drag.clone() {
                view.move_tool(&key, event.position - offset, surface);
                cx.notify();
            }
        });
        let finish_drag = cx.listener(move |view, event: &MouseUpEvent, _, cx| {
            if event.button == MouseButton::Left
                && let Some((key, offset)) = view.drag.take()
            {
                view.move_tool(&key, event.position - offset, surface);
                view.finish_change(cx);
            }
        });
        div()
            .id("card-workspace")
            .track_focus(&self.focus)
            .size_full()
            .relative()
            .overflow_hidden()
            .on_key_down(|event, window, cx| {
                if event.keystroke.key == "escape" {
                    close(window, cx);
                    cx.stop_propagation();
                }
            })
            // Keep the active drag connected when the pointer crosses another card.
            .child(
                canvas(
                    |_, _, _| (),
                    move |_, (), window, _| {
                        window.on_mouse_event(move |event, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                move_drag(event, window, cx);
                            }
                        });
                        window.on_mouse_event(move |event, phase, window, cx| {
                            if phase == DispatchPhase::Capture {
                                finish_drag(event, window, cx);
                            }
                        });
                    },
                )
                .absolute()
                .inset_0(),
            )
            .child(
                div()
                    .id("card-workspace-backdrop")
                    .absolute()
                    .inset_0()
                    .bg(rgba(0x00000078))
                    .on_click(|_, window, cx| close(window, cx)),
            )
            .children(
                cards
                    .into_iter()
                    .map(|(key, item, bounds, folded, content)| {
                        let name = item.name();
                        let drag_key = key.clone();
                        let fold_key = key.clone();
                        let fold = if folded { crate::i18n::tr("展开", "Expand") } else { crate::i18n::tr("折叠", "Fold") };
                        let outside = item.clone();
                        div()
                            .id(SharedString::from(format!("workspace-card:{key}")))
                            .occlude()
                            .absolute()
                            .left(bounds.origin.x)
                            .top(bounds.origin.y)
                            .w(bounds.size.width)
                            .h(bounds.size.height)
                            .flex()
                            .flex_col()
                            .bg(background)
                            .border_1()
                            .border_color(border)
                            .rounded_md()
                            .overflow_hidden()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .flex_none()
                                    .px_2()
                                    .h(px(30.))
                                    .border_b_1()
                                    .border_color(border)
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .truncate()
                                            .cursor_move()
                                            .child(name.clone())
                                            .on_mouse_down(
                                                MouseButton::Left,
                                                cx.listener(
                                                    move |view, event: &MouseDownEvent, _, cx| {
                                                        view.drag = Some((
                                                            drag_key.clone(),
                                                            event.position - bounds.origin,
                                                        ));
                                                        view.bring_forward(&drag_key);
                                                        cx.notify();
                                                    },
                                                ),
                                            ),
                                    )
                                    .when(matches!(item, Item::Note(_)), |header| {
                                        header.child(
                                            Button::new("fold-workspace-note")
                                                .icon(if folded {
                                                    IconName::Maximize
                                                } else {
                                                    IconName::Minus
                                                })
                                                .ghost()
                                                .tooltip(format!("{fold} {name}"))
                                                .accessibility_label(format!("{fold} {name}"))
                                                .on_click(cx.listener(move |view, _, _, cx| {
                                                    if let Some(editor) =
                                                        view.note_editors.get(&fold_key)
                                                    {
                                                        editor.update(cx, |note, cx| note.save(cx));
                                                    }
                                                    view.layout
                                                        .0
                                                        .get_mut(&fold_key)
                                                        .expect("rendered note layout")
                                                        .folded = !folded;
                                                    view.finish_change(cx);
                                                })),
                                        )
                                    })
                                    .child(
                                        Button::new("workspace-open-window")
                                            .icon(IconName::ExternalLink)
                                            .ghost()
                                            .tooltip(crate::i18n::tr_format!("在窗口中打开 {name}", "Open {name} in a window"))
                                            .accessibility_label(crate::i18n::tr_format!("在窗口中打开 {name}", "Open {name} in a window"))
                                            .on_click(move |_, window, cx| {
                                                close(window, cx);
                                                let outside = outside.clone();
                                                cx.defer(move |cx| match outside {
                                                    Item::Clipboard => super::run_builtin_action(crate::launcher::commands::PaneBuiltinAction::OpenClipboard, cx),
                                                    Item::Note(note) => super::open_note_manager(note.id, cx),
                                                    Item::Screenshot(_) => super::open_screenshot_history(cx),
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("remove-workspace-tool")
                                            .icon(IconName::X)
                                            .ghost()
                                            .tooltip(crate::i18n::tr_format!("移除 {name}", "Remove {name}"))
                                            .accessibility_label(crate::i18n::tr_format!("移除 {name}", "Remove {name}"))
                                            .on_click(cx.listener(move |view, _, window, cx| {
                                                view.layout.0.remove(&key);
                                                view.order.retain(|entry| entry != &key);
                                                view.update_tools(window, cx);
                                                view.finish_change(cx);
                                            })),
                                    ),
                            )
                            .when(!folded, |card| {
                                card.child(
                                    div().flex_1().min_h_0().overflow_hidden().child(content),
                                )
                            })
                    }),
            )
            .child(
                div()
                    .absolute()
                    .top_3()
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .occlude()
                            .flex()
                            .items_center()
                            .gap_1()
                            .px_2()
                            .py_1()
                            .bg(background)
                            .rounded_md()
                            .border_1()
                            .border_color(border)
                            .child(
                                Button::new("workspace-toggle")
                                    .ghost()
                                    .label(if self.hidden {
                                        crate::i18n::tr("显示卡片", "Show cards")
                                    } else {
                                        crate::i18n::tr("隐藏卡片", "Hide cards")
                                    })
                                    .on_click(cx.listener(|view, _, window, cx| {
                                        view.hidden = !view.hidden;
                                        view.update_tools(window, cx);
                                        cx.notify();
                                    })),
                            )
                            .children(quick_tools.into_iter().map(|(key, name)| {
                                Button::new(key).ghost().label(name).on_click(cx.listener(
                                    move |view, _, window, cx| {
                                        view.add(key, window, cx);
                                    },
                                ))
                            }))
                            .when(cfg.module_enabled(ModuleId::Notes), |toolbar| toolbar.child(
                                Button::new("workspace-new-note")
                                    .icon(IconName::Plus)
                                    .label(crate::i18n::tr("新建便签", "New note"))
                                    .disabled(self.creating_note)
                                    .on_click(cx.listener(|view, _, window, cx| view.create_note(window, cx)))
                            ))
                            .when(!available.is_empty(), |toolbar| {
                                toolbar.child(
                                    Button::new("workspace-catalog")
                                        .icon(IconName::Plus)
                                        .label(crate::i18n::tr("添加卡片", "Add card"))
                                        .dropdown_menu(move |menu, _, _| {
                                            available.iter().fold(menu, |menu, (key, name)| {
                                                let workspace = workspace.clone();
                                                let key = key.clone();
                                                menu.item(
                                                    PopupMenuItem::new(name.clone()).on_click(
                                                        move |_, window, cx| {
                                                            let _ =
                                                                workspace.update(cx, |view, cx| {
                                                                    view.add(&key, window, cx)
                                                                });
                                                        },
                                                    ),
                                                )
                                            })
                                        }),
                                )
                            })
                            .child(
                                Button::new("workspace-settings")
                                    .icon(IconName::Settings)
                                    .ghost()
                                    .tooltip(crate::i18n::tr("设置", "Settings"))
                                    .accessibility_label(crate::i18n::tr("设置", "Settings"))
                                    .on_click(|_, window, cx| {
                                        close(window, cx);
                                        cx.defer(super::open_settings);
                                    }),
                            )
                            .child(
                                Button::new("workspace-close")
                                    .icon(IconName::X)
                                    .ghost()
                                    .tooltip(crate::i18n::tr("关闭桌面卡片", "Close card desktop"))
                                    .accessibility_label(crate::i18n::tr("关闭桌面卡片", "Close card desktop"))
                                    .on_click(|_, window, cx| close(window, cx)),
                            ),
                    ),
            )
            .when_some(self.error.clone(), |pane, error| {
                pane.child(
                    div()
                        .absolute()
                        .left_4()
                        .bottom_4()
                        .p_2()
                        .bg(background)
                        .child(error),
                )
            })
    }
}
