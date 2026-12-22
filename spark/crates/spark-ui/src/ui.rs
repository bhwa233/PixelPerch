use crate::{
    app, clipboard,
    launcher::{
        self, LauncherState,
        commands::{self, CommandTarget},
        query::{
            self, FileAttachmentAction, ImageAction, Query, QueryAction, Row, TextAction,
            TextAttachment, TextTarget, TextTargetAction, TextTargetKind,
        },
        state::{IconStyle, KeepInput, QuickLinkHit, QuickLinkKind},
    },
    platform,
    settings::HotkeySpec,
};
use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::{IconName, Theme};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::collections::HashMap;
use std::path::PathBuf;

mod launcher_layout;

actions!(
    pane,
    [
        LauncherOpenSecondary,
        FormFocusNext,
        FormFocusPrevious,
    ]
);

pub(crate) fn bind_keys(cx: &mut App) {
    // Match the focused input and list contexts to take precedence over Kit's Tab bindings.
    let context = Some("PaneLauncher || (PaneLauncher > (List || Input))");
    cx.bind_keys([
        KeyBinding::new("tab", LauncherOpenSecondary, context),
        KeyBinding::new("tab", FormFocusNext, Some("PaneForm > Input")),
        KeyBinding::new("shift-tab", FormFocusPrevious, Some("PaneForm > Input")),
    ]);
}

pub(crate) fn form_with_tab_navigation() -> Div {
    div()
        .key_context("PaneForm")
        .on_action(|_: &FormFocusNext, window, cx| window.focus_next(cx))
        .on_action(|_: &FormFocusPrevious, window, cx| window.focus_prev(cx))
}

struct ImageAttachment {
    path: PathBuf,
    label: String,
    copied_at: Option<i64>,
}

#[derive(Default)]
struct SearchTasks {
    files: Option<Task<()>>,
    notes: Option<Task<()>>,
    suggestions: Option<Task<()>>,
}

pub(crate) struct Apps {
    shortcuts: Vec<launcher::Shortcut>,
    icons: HashMap<String, PathBuf>,
    pub(crate) state: LauncherState,
    pending_save: Option<Task<()>>,
    save_revision: u64,
    save_failed: bool,
    quit_after_save: bool,
    rows: Vec<Row>,
    image_attachment: Option<ImageAttachment>,
    attached_files: Vec<PathBuf>,
    text_target: Option<TextTarget>,
    attached_text: Option<TextAttachment>,
    query: String,
    note_hits: Vec<(i64, String, String)>,
    file_preview: Option<crate::files::Page>,
    search: SearchTasks,
    icon_load: Option<Task<()>>,
    web_suggestions: Vec<String>,
    prompt: Option<(QuickLinkHit, bool)>,
    power_command_running: bool,
    selected: Option<usize>,
    loading: bool,
    notes_enabled: bool,
    error: Option<String>,
    catalog_errors: Vec<String>,
}

impl Apps {
    fn query_context(&self) -> Query<'_> {
        Query {
            query: &self.query,
            state: &self.state,
            shortcuts: &self.shortcuts,
            has_image: self.image_attachment.is_some(),
            has_files: !self.attached_files.is_empty(),
            text_target: self.text_target.as_ref(),
            attached_text: self.attached_text.as_ref(),
            note_hits: &self.note_hits,
            file_preview: self.file_preview.as_ref(),
            web_suggestions: &self.web_suggestions,
            notes_enabled: self.notes_enabled,
        }
    }

    fn rebuild_rows(&mut self) {
        let rows = self.query_context().rows();
        self.selected = query::selection_after_results(&self.rows, self.selected, &rows);
        self.rows = rows;
    }

    fn selected_app(&self) -> Option<&launcher::Shortcut> {
        let row = self.selected?;
        match self.rows.get(row)? {
            Row::App { index, .. } => self.shortcuts.get(*index),
            _ => None,
        }
    }

    fn persist_state(&mut self, cx: &mut Context<Self>) {
        self.save_revision += 1;
        let revision = self.save_revision;
        let previous = self.pending_save.take();
        let state = self.state.clone();
        self.pending_save = Some(cx.spawn(async move |model, cx| {
            if let Some(previous) = previous {
                previous.await;
            }
            let result = cx
                .background_spawn(async move { state.save(&crate::storage::data_directory()?) })
                .await;
            let _ = model.update(cx, |list, cx| {
                if revision != list.save_revision {
                    return;
                }
                list.pending_save = None;
                let quitting = std::mem::take(&mut list.quit_after_save);
                match result {
                    Ok(()) => {
                        list.save_failed = false;
                        if quitting {
                            cx.defer(app::finish_quit);
                        }
                    }
                    Err(error) => {
                        list.save_failed = true;
                        if quitting {
                            app::recover_after_failed_quit(cx);
                        }
                        platform::startup_error(error.to_string(), cx).detach();
                    }
                }
            });
        }));
        cx.notify();
    }

    pub(crate) fn flush_for_quit(&mut self, cx: &mut Context<Self>) {
        if self.pending_save.is_none() && !self.save_failed {
            cx.defer(app::finish_quit);
        } else {
            self.quit_after_save = true;
            if self.pending_save.is_none() {
                self.persist_state(cx);
            }
        }
    }

    pub(crate) fn update_settings(
        &mut self,
        change: impl FnOnce(&mut LauncherState),
        cx: &mut Context<Self>,
    ) {
        change(&mut self.state);
        if !self.state.web_suggestions {
            self.search.suggestions = None;
            self.web_suggestions.clear();
        }
        self.rebuild_rows();
        self.persist_state(cx);
    }

    fn open_selected_app(
        &mut self,
        index: usize,
        admin: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(shortcut) = self.shortcuts.get(index) else {
            return;
        };
        let id = shortcut.id();
        let name = shortcut.name.clone();
        let path = shortcut.path.clone();
        let res = if admin {
            platform::host::open_target(&path.to_string_lossy(), None, true)
        } else {
            platform::open(window, &path)
        };
        match res {
            Ok(()) => {
                self.state.record_launch(&self.query, &id);
                self.persist_state(cx);
                app::dismiss(window, cx, false);
            }
            Err(error) => {
                self.error = Some(format!("Could not open {name}: {error}"));
                cx.notify();
            }
        }
    }

    fn refresh_results(&mut self, cx: &mut Context<Self>) {
        let rows = self.query_context().rows();
        self.selected = query::selection_after_results(&self.rows, self.selected, &rows);
        self.rows = rows;
        cx.notify();
    }

    fn perform_search(&mut self, query: &str, cx: &mut Context<Self>) {
        self.search = SearchTasks::default();
        self.query = query.to_owned();
        self.notes_enabled =
            app::host_settings(cx).module_enabled(crate::settings::ModuleId::Notes);
        self.note_hits.clear();
        self.file_preview = None;
        self.web_suggestions.clear();
        if !self.shortcuts.is_empty() {
            self.error = None;
        }
        self.selected = None;
        self.refresh_results(cx);

        let trimmed = query.trim();
        if trimmed.is_empty()
            || self.image_attachment.is_some()
            || !self.attached_files.is_empty()
            || self.attached_text.is_some()
        {
            return;
        }
        if self.query_context().search_files() {
            match crate::files::Search::new() {
                Ok((search, cancel)) => {
                    let query = trimmed.to_owned();
                    let job = cx.background_spawn(async move {
                        search.page(&query, crate::files::Category::All, false, 0)
                    });
                    self.search.files = Some(cx.spawn(async move |model, cx| {
                        let _cancel = cancel;
                        match job.await {
                            Ok(page) => {
                                let _ = model.update(cx, |model, cx| {
                                    model.file_preview = Some(page);
                                    model.refresh_results(cx);
                                });
                            }
                            Err(error) => eprintln!("File search failed: {error}"),
                        }
                    }));
                }
                Err(error) => eprintln!("File search unavailable: {error}"),
            }
        }
        let needle = trimmed.to_owned();
        let notes = cx.background_spawn(async move { query::search_notes(&needle) });
        self.search.notes = Some(cx.spawn(async move |model, cx| match notes.await {
            Ok(hits) => {
                let _ = model.update(cx, |model, cx| {
                    model.note_hits = hits;
                    model.refresh_results(cx);
                });
            }
            Err(error) => eprintln!("Note search failed: {error}"),
        }));
        if self.state.web_suggestions && !trimmed.starts_with('>') {
            let query = trimmed.to_owned();
            let suggestions =
                cx.background_spawn(async move { commands::fetch_web_suggestions(&query).await });
            self.search.suggestions =
                Some(cx.spawn(async move |model, cx| match suggestions.await {
                    Ok(hits) => {
                        let _ = model.update(cx, |model, cx| {
                            model.web_suggestions = hits;
                            model.refresh_results(cx);
                        });
                    }
                    Err(error) => eprintln!("Web suggestions failed: {error}"),
                }));
        }
    }

    fn confirm(&mut self, secondary: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.power_command_running {
            return;
        }
        let Some(index) = self.selected else {
            return;
        };
        let Some(row) = self.rows.get(index).cloned() else {
            return;
        };
        match row {
            Row::QueryAction(action) => {
                let text = self.query.trim().to_owned();
                if text.is_empty() {
                    return;
                }
                match action {
                    QueryAction::DesktopNote | QueryAction::SaveNote => {
                        match app::save_attachment_note(
                            text,
                            matches!(action, QueryAction::DesktopNote),
                            cx,
                        ) {
                            Ok(()) => app::dismiss(window, cx, false),
                            Err(error) => {
                                self.error = Some(format!("{}: {error}", action.title()));
                                cx.notify();
                            }
                        }
                    }
                    QueryAction::Dictionary => {
                        app::dismiss(window, cx, false);
                        app::open_translation(Some(text), cx);
                    }
                    QueryAction::WebSearch => {
                        let Some(hit) = self.state.default_web_search(&text) else {
                            return;
                        };
                        match platform::host::open_target(&hit.url, None, false) {
                            Ok(()) => {
                                self.state.record_web_search(&text);
                                self.persist_state(cx);
                                app::dismiss(window, cx, false);
                            }
                            Err(error) => {
                                self.error = Some(format!("{}: {error}", action.title()));
                                cx.notify();
                            }
                        }
                    }
                }
            }
            Row::TextAttachment(action) => {
                let Some(attachment) = &self.attached_text else {
                    return;
                };
                let text = attachment.text.clone();
                let result = match action {
                    TextAction::Translate => {
                        app::dismiss(window, cx, false);
                        app::open_translation(Some(text), cx);
                        return;
                    }
                    TextAction::Files => {
                        // Pane searches with the first nonempty line, up to 100 UTF-16 units.
                        let line = text
                            .lines()
                            .map(str::trim)
                            .find(|line| !line.is_empty())
                            .unwrap_or_default();
                        let mut remaining = 100;
                        let query: String = line
                            .chars()
                            .take_while(|ch| {
                                let length = ch.len_utf16();
                                if length > remaining {
                                    return false;
                                }
                                remaining -= length;
                                true
                            })
                            .collect();
                        app::open_file_search(query, window, cx);
                        return;
                    }
                    TextAction::Web => {
                        let Some(hit) = self.state.default_web_search(&text) else {
                            return;
                        };
                        platform::host::open_target(&hit.url, None, false)
                            .map_err(|error| error.to_string())
                            .map(|()| {
                                self.state.record_web_search(&text);
                                self.persist_state(cx);
                            })
                    }
                    TextAction::SaveNote | TextAction::DesktopNote => app::save_attachment_note(
                        text,
                        matches!(action, TextAction::DesktopNote),
                        cx,
                    ),
                };
                match result {
                    Ok(()) => app::dismiss(window, cx, false),
                    Err(error) => {
                        self.error = Some(format!("{}: {error}", action.title()));
                        cx.notify();
                    }
                }
            }
            Row::TextTarget(action) => {
                let Some(target) = &self.text_target else {
                    return;
                };
                let result = match action {
                    TextTargetAction::Open => {
                        platform::host::open_target(&target.path.to_string_lossy(), None, false)
                    }
                    TextTargetAction::Reveal => platform::host::reveal_in_explorer(&target.path),
                };
                match result {
                    Ok(()) => app::dismiss(window, cx, false),
                    Err(error) => {
                        self.error = Some(format!("{}: {error}", action.title(target)));
                        cx.notify();
                    }
                }
            }
            Row::AttachedFile(action) => {
                let result = match action {
                    FileAttachmentAction::Open => self.attached_files.iter().try_for_each(|path| {
                        platform::host::open_target(&path.to_string_lossy(), None, false)
                    }),
                    FileAttachmentAction::Reveal => self
                        .attached_files
                        .iter()
                        .try_for_each(|path| platform::host::reveal_in_explorer(path)),
                    FileAttachmentAction::CopyPaths => platform::clipboard::write_text(
                        window,
                        platform::selection::file_text(&self.attached_files, false),
                    ),
                };
                match result {
                    Ok(()) => app::dismiss(
                        window,
                        cx,
                        matches!(action, FileAttachmentAction::CopyPaths),
                    ),
                    Err(error) => {
                        self.error = Some(format!("{}: {error}", action.title()));
                        cx.notify();
                    }
                }
            }
            Row::Image(action) => {
                let Some(image) = self.image_attachment.take() else {
                    return;
                };
                self.rebuild_rows();
                self.selected = (!self.rows.is_empty()).then_some(0);
                app::dismiss(window, cx, true);
                let job = cx.background_spawn(async move {
                    match action {
                        ImageAction::Save => {
                            let date = image
                                .copied_at
                                .and_then(|stamp| chrono::DateTime::from_timestamp(stamp, 0))
                                .map_or_else(chrono::Local::now, |date| {
                                    date.with_timezone(&chrono::Local)
                                });
                            let prefix = crate::i18n::tr("截图", "Screenshot");
                            let name = format!("{prefix} {}.png", date.format("%Y-%m-%d %H-%M-%S"));
                            platform::clipboard::save_image_dialog(&image.path, &name)?;
                            Ok(None)
                        }
                        ImageAction::Copy => {
                            let bytes = std::fs::read(image.path)?;
                            platform::clipboard::prepare(clipboard::Content::Image(bytes)).map(Some)
                        }
                    }
                });
                cx.spawn_in(window, async move |_, cx| {
                    let result = job.await;
                    let _ = cx.update(|window, cx| {
                        let result = result.and_then(|payload| {
                            if let Some(payload) = payload {
                                platform::clipboard::write(window, payload)?;
                            }
                            Ok(())
                        });
                        if let Err(error) = result {
                            platform::startup_error(format!("{}: {error}", action.title()), cx)
                                .detach();
                        }
                    });
                })
                .detach();
            }
            Row::File(hit) => {
                match platform::host::open_target(&hit.path.to_string_lossy(), None, false) {
                    Ok(()) => app::dismiss(window, cx, false),
                    Err(error) => {
                        self.error = Some(error.to_string());
                        cx.notify();
                    }
                }
            }
            Row::MoreFiles(_) => app::open_file_search(self.query.clone(), window, cx),
            Row::Calculator(value) => {
                cx.write_to_clipboard(ClipboardItem::new_string(value));
                app::dismiss(window, cx, true);
            }
            Row::Terminal(cmd) => match commands::execute_terminal(&cmd) {
                Ok(()) => {
                    self.state.record_terminal(&cmd);
                    self.persist_state(cx);
                    app::dismiss(window, cx, false);
                }
                Err(error) => {
                    self.error = Some(error.to_string());
                    cx.notify();
                }
            },
            Row::QuickLink(hit) => {
                if hit.prompt.is_some() {
                    self.prompt = Some((hit, secondary));
                    cx.notify();
                    return;
                }
                self.execute_quick_link(hit, secondary, window, cx);
            }
            Row::WebSearch(hit) => match platform::host::open_target(&hit.url, None, false) {
                Ok(()) => {
                    self.state.record_web_search(&hit.query);
                    self.persist_state(cx);
                    app::dismiss(window, cx, false);
                }
                Err(error) => {
                    self.error = Some(error.to_string());
                    cx.notify();
                }
            },
            Row::WebSuggestion { query, url, .. } => {
                match platform::host::open_target(&url, None, false) {
                    Ok(()) => {
                        self.state.record_web_search(&query);
                        self.persist_state(cx);
                        app::dismiss(window, cx, false);
                    }
                    Err(error) => {
                        self.error = Some(error.to_string());
                        cx.notify();
                    }
                }
            }
            Row::System(cmd)
                if matches!(
                    cmd.target,
                    CommandTarget::SignOut | CommandTarget::Hibernate
                ) =>
            {
                let prompt = matches!(cmd.target, CommandTarget::SignOut).then(|| {
                    window.prompt(
                        PromptLevel::Warning,
                        crate::i18n::tr("退出 Windows 登录？", "Sign out of Windows?"),
                        None,
                        &[
                            crate::i18n::tr("取消", "Cancel"),
                            crate::i18n::tr("退出登录", "Sign out"),
                        ],
                        cx,
                    )
                });
                self.power_command_running = true;
                cx.spawn_in(window, async move |list, cx| {
                    let confirmed = match prompt {
                        Some(prompt) => matches!(prompt.await, Ok(1)),
                        None => true,
                    };
                    let result = if confirmed {
                        Some(
                            cx.background_spawn(
                                async move { commands::execute_system_command(cmd) },
                            )
                            .await,
                        )
                    } else {
                        None
                    };
                    let _ = cx.update(|window, cx| {
                        let _ = list.update(cx, |list, cx| {
                            list.power_command_running = false;
                            match result {
                                Some(Ok(_)) => app::dismiss(window, cx, false),
                                Some(Err(error)) => {
                                    list.error = Some(error.to_string());
                                    cx.notify();
                                }
                                None => {}
                            }
                        });
                    });
                })
                .detach();
            }
            Row::System(cmd) => match commands::execute_system_command(cmd) {
                Ok(Some(commands::PaneBuiltinAction::CardDesktop)) => {
                    app::card_workspace::open_from_launcher(window, cx);
                }
                Ok(Some(commands::PaneBuiltinAction::OpenClipboard)) => {
                    app::open_clipboard_from_launcher(window, cx);
                }
                Ok(Some(action)) => {
                    app::dismiss(window, cx, false);
                    app::run_builtin_action(action, cx);
                }
                Ok(None) => app::dismiss(window, cx, false),
                Err(error) => {
                    self.error = Some(error.to_string());
                    cx.notify();
                }
            },
            Row::Note { id, .. } => {
                app::dismiss(window, cx, false);
                app::open_note_from_launcher(id, cx);
            }
            Row::App {
                index: shortcut_index,
                ..
            } => self.open_selected_app(shortcut_index, secondary, window, cx),
        }
    }

    fn execute_quick_link(
        &mut self,
        hit: QuickLinkHit,
        secondary: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let result = match hit.kind {
            QuickLinkKind::Url | QuickLinkKind::Executable => {
                platform::host::open_target(&hit.target, hit.args.as_deref(), secondary)
            }
            QuickLinkKind::Command => commands::execute_terminal(&hit.target),
        };
        match result {
            Ok(()) => {
                app::dismiss(window, cx, false);
                true
            }
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
                false
            }
        }
    }
}

pub(crate) struct Launcher {
    apps: Entity<Apps>,
    text_target_probe: Option<Task<()>>,
    directory_change: Option<Task<()>>,
    portable_dirs: Vec<std::path::PathBuf>,
    editing_app: Option<(String, String)>,
    query_input: Entity<InputState>,
    result_scroll: ScrollHandle,
    installed_fonts: Vec<String>,
    result_bands: Vec<launcher_layout::Band>,
    quick_link_form: Option<launcher_layout::QuickLinkForm>,
    window_size: Option<(f32, f32)>,
    _query_changed: Subscription,
    _escape: Subscription,
    _activation: Subscription,
    alias_input: Entity<InputState>,
    hotkey_input: Entity<InputState>,
    _appearance: Subscription,
    _apps_changed: Subscription,
}

impl Launcher {
    pub fn new(window: &mut Window, initial_state: LauncherState, cx: &mut Context<Self>) -> Self {
        let notes_enabled = app::host_settings(cx).module_enabled(crate::settings::ModuleId::Notes);
        let apps = cx.new(|_| Apps {
            shortcuts: Vec::new(),
            icons: HashMap::new(),
            state: initial_state,
            pending_save: None,
            save_revision: 0,
            save_failed: false,
            quit_after_save: false,
            rows: Vec::new(),
            image_attachment: None,
            attached_files: Vec::new(),
            text_target: None,
            attached_text: None,
            query: String::new(),
            note_hits: Vec::new(),
            file_preview: None,
            search: SearchTasks::default(),
            icon_load: None,
            web_suggestions: Vec::new(),
            prompt: None,
            power_command_running: false,
            selected: None,
            loading: true,
            notes_enabled,
            error: None,
            catalog_errors: Vec::new(),
        });
        let query_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(launcher_layout::search_placeholder())
        });
        let query_changed = cx.subscribe_in(&query_input, window, Self::on_query_input);
        query_input.read(cx).focus_handle(cx).focus(window, cx);
        let alias_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(crate::i18n::tr("别名，例如 wx", "Alias e.g. wx"))
        });
        let hotkey_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::tr(
                "快捷键，例如 Ctrl+Alt+1",
                "Hotkey e.g. Ctrl+Alt+1",
            ))
        });
        let window_id = window.window_handle().window_id();
        let launcher_view = cx.weak_entity();
        let escape = cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle().window_id() == window_id
                && event.keystroke.key == "escape"
                && !event
                    .context_stack
                    .iter()
                    .any(|context| context.contains("PopupMenu"))
                && launcher_view
                    .update(cx, |view, cx| view.escape(window, cx))
                    .is_ok()
            {
                window.prevent_default();
                cx.stop_propagation();
            }
        });
        let activation = cx.observe_window_activation(window, |view, window, cx| {
            view.dismiss_if_blurred(window, cx);
        });
        Self {
            _apps_changed: cx.observe(&apps, |_, _, cx| cx.notify()),
            apps,
            query_input,
            result_scroll: ScrollHandle::new(),
            installed_fonts: platform::host::installed_fonts(),
            result_bands: Vec::new(),
            quick_link_form: None,
            window_size: None,
            _query_changed: query_changed,
            _escape: escape,
            _activation: activation,
            text_target_probe: None,
            directory_change: None,
            portable_dirs: Vec::new(),
            editing_app: None,
            alias_input,
            hotkey_input,
            _appearance: window.observe_window_appearance(apply_appearance),
        }
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.query_input.read(cx).focus_handle(cx).focus(window, cx);
    }

    pub(crate) fn cancel_search(&mut self, cx: &mut Context<Self>) {
        self.text_target_probe = None;
        self.apps
            .update(cx, |model, _| model.search = SearchTasks::default());
    }

    pub(crate) fn prepare_open(
        &mut self,
        hidden_at: Option<std::time::Instant>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let keep = match self.apps.read(cx).state.keep_input {
            KeepInput::Clear => false,
            // Pane measures its one-minute setting from when the launcher was hidden.
            KeepInput::OneMinute => hidden_at
                .is_some_and(|hidden| hidden.elapsed() < std::time::Duration::from_secs(60)),
            KeepInput::Always => true,
        };
        self.text_target_probe = None;
        let had_attachment_rows = self.apps.update(cx, |model, _| {
            let had_image = model.image_attachment.take().is_some();
            let had_files = !model.attached_files.is_empty();
            model.attached_files.clear();
            let had_target = model.text_target.take().is_some();
            let had_text = model.attached_text.take().is_some();
            had_image || had_files || had_target || had_text
        });
        let had_query = !self.query_input.read(cx).value().is_empty();
        if !keep && had_query {
            self.query_input
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
        if had_attachment_rows || had_query {
            self.refresh_attachment_query(window, cx);
        }
        self.focus(window, cx);
        if keep && had_query {
            self.query_input
                .update(cx, |input, cx| input.select_all(window, cx));
        }
        cx.notify();
    }

    pub(crate) fn dismiss_if_blurred(&self, window: &Window, cx: &mut Context<Self>) {
        if !window.is_window_active()
            && platform::visible(window)
            && !platform::has_foreground(window)
            && self.apps.read(cx).state.hide_on_blur
            && !app::clipboard_over_launcher(cx)
        {
            app::dismiss(window, cx, false);
        }
    }

    pub(crate) fn auto_attach_seconds(&self, cx: &App) -> u64 {
        self.apps.read(cx).state.auto_attach_seconds
    }

    pub(crate) fn use_clipboard_entry(
        &mut self,
        entry: clipboard::Entry,
        fill_short_query: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if entry.files {
            self.attach_files(
                entry
                    .text
                    .lines()
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
                    .map(std::path::PathBuf::from)
                    .collect(),
                window,
                cx,
            );
        } else if let Some(image) = entry.image {
            match image::image_dimensions(&image) {
                Ok((width, height)) => {
                    self.text_target_probe = None;
                    let label = crate::i18n::tr("图片", "Image");
                    self.apps.update(cx, |model, _| {
                        model.attached_files.clear();
                        model.text_target = None;
                        model.attached_text = None;
                        model.image_attachment = Some(ImageAttachment {
                            path: image,
                            label: format!("{label} {width}×{height}"),
                            copied_at: entry.copied_at,
                        });
                    });
                    self.refresh_attachment_query(window, cx);
                    self.focus(window, cx);
                }
                Err(error) => {
                    self.apps.update(cx, |model, cx| {
                        model.error = Some(format!("Could not read clipboard image: {error}"));
                        cx.notify();
                    });
                }
            }
        } else {
            let text = entry.text.trim();
            // Pane fills the query only for nonempty single-line text up to 100 UTF-16 units.
            if fill_short_query
                && !text.is_empty()
                && text.encode_utf16().count() <= 100
                && !text.contains(['\r', '\n'])
            {
                self.text_target_probe = None;
                self.apps.update(cx, |model, _| {
                    model.attached_files.clear();
                    model.image_attachment = None;
                    model.text_target = None;
                    model.attached_text = None;
                });
                let input = self.query_input.clone();
                input.update(cx, |input, cx| input.set_value(text, window, cx));
                self.on_query_input(&input, &InputEvent::Change, window, cx);
                self.focus(window, cx);
                cx.notify();
            } else {
                self.attach_text(entry.text, window, cx);
            }
        }
    }

    pub fn attach_files(
        &mut self,
        files: Vec<std::path::PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apps.update(cx, |model, _| {
            model.attached_files = files;
            model.image_attachment = None;
            model.text_target = None;
            model.attached_text = None;
        });
        self.text_target_probe = None;
        self.refresh_attachment_query(window, cx);
        self.focus(window, cx);
        cx.notify();
    }

    pub fn attach_text(&mut self, text: String, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_attachment(window, cx);
        let probe_text = text.clone();
        let detect = cx.background_spawn(async move {
            let path = platform::selection::selection_open_target(&probe_text)?;
            let kind = if path
                .to_str()
                .is_some_and(|path| path.starts_with("http://") || path.starts_with("https://"))
            {
                TextTargetKind::Web
            } else if path.is_dir() {
                TextTargetKind::Folder
            } else {
                TextTargetKind::File
            };
            Some(TextTarget { path, kind })
        });
        let settings = app::host_settings(cx);
        self.apps.update(cx, |model, _| {
            model.attached_text = Some(TextAttachment {
                text,
                notes_enabled: settings.module_enabled(crate::settings::ModuleId::Notes),
            });
        });
        self.refresh_attachment_query(window, cx);
        self.text_target_probe = Some(cx.spawn(async move |view, cx| {
            if let Some(target) = detect.await {
                let _ = view.update(cx, |view, cx| {
                    view.apps.update(cx, |model, cx| {
                        model.text_target = Some(target);
                        model.rebuild_rows();
                        model.selected = (!model.rows.is_empty()).then_some(0);
                        cx.notify();
                    });
                });
            }
        }));
        self.focus(window, cx);
        cx.notify();
    }

    fn refresh_attachment_query(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = self.query_input.clone();
        self.on_query_input(&input, &InputEvent::Change, window, cx);
        cx.notify();
    }

    fn clear_attachment(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        self.text_target_probe = None;
        let had_rows = self.apps.update(cx, |model, _| {
            let had_image = model.image_attachment.take().is_some();
            let had_files = !model.attached_files.is_empty();
            model.attached_files.clear();
            let had_target = model.text_target.take().is_some();
            let had_text = model.attached_text.take().is_some();
            had_image || had_files || had_target || had_text
        });
        if had_rows {
            self.refresh_attachment_query(window, cx);
        }
        cx.notify();
        had_rows
    }

    pub(crate) fn model(&self) -> Entity<Apps> {
        self.apps.clone()
    }

    pub fn shortcuts_map(&self, cx: &App) -> HashMap<String, PathBuf> {
        self.shortcuts(cx)
            .iter()
            .map(|s| (s.id(), s.path.clone()))
            .collect()
    }

    pub(crate) fn shortcuts<'a>(&self, cx: &'a App) -> &'a [launcher::Shortcut] {
        &self.apps.read(cx).shortcuts
    }

    pub(crate) fn shortcut_icon<'a>(&self, id: &str, cx: &'a App) -> Option<&'a PathBuf> {
        self.apps.read(cx).icons.get(id)
    }

    pub fn set_index(
        &mut self,
        result: std::io::Result<launcher::Catalog>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let updated = result.is_ok();
        self.apps.update(cx, |delegate, cx| {
            delegate.loading = false;
            match result {
                Ok(catalog) => {
                    self.portable_dirs = catalog.portable_directories;
                    delegate.icon_load = None;
                    delegate.icons.clear();
                    delegate.shortcuts = catalog.apps;
                    delegate.catalog_errors = catalog.errors;
                    delegate.error = None;
                    let rows = delegate.query_context().rows();
                    delegate.selected =
                        query::selection_after_results(&delegate.rows, delegate.selected, &rows);
                    delegate.rows = rows;
                }
                Err(error) => {
                    delegate.error = Some(format!("Could not load launcher apps: {error}"));
                }
            }
            cx.notify();
        });
        if !updated {
            return;
        }
        let targets: Vec<(String, PathBuf)> = self
            .apps
            .read(cx)
            .shortcuts
            .iter()
            .map(|s| (s.id(), s.path.clone()))
            .collect();
        if !targets.is_empty() {
            let job = cx.background_spawn(async move {
                let mut map = HashMap::new();
                let mut errors = Vec::new();
                let dir = match crate::storage::data_directory() {
                    Ok(dir) => dir,
                    Err(error) => return (map, vec![error.to_string()]),
                };
                for (id, path) in targets {
                    // Let dropping the old catalog task stop work between synchronous Shell calls.
                    futures_lite::future::yield_now().await;
                    match launcher::icons::cached_icon_png(&dir, &path) {
                        Ok(Some(png)) => {
                            map.insert(id, png);
                        }
                        Ok(None) => {}
                        Err(error) => errors.push(format!("{}: {error}", path.display())),
                    }
                }
                (map, errors)
            });
            self.apps.update(cx, |list, cx| {
                list.icon_load = Some(cx.spawn(async move |model, cx| {
                    let (icons, errors) = job.await;
                    let _ = model.update(cx, |list, cx| {
                        list.icons = icons;
                        list.catalog_errors.extend(errors);
                        cx.notify();
                    });
                }));
            });
        }
        cx.defer(app::reload_app_hotkeys);
    }

    fn effective_text(&self, cx: &App) -> Option<String> {
        if let Some(text) = &self.apps.read(cx).attached_text
            && !text.text.trim().is_empty()
        {
            return Some(text.text.clone());
        }
        let q = self.apps.read(cx).query.trim().to_owned();
        (!q.is_empty()).then_some(q)
    }

    fn run_text_action(&self, slot: usize, window: &Window, cx: &mut Context<Self>) {
        let text = self.effective_text(cx);
        match slot {
            3 => {
                let query = text.unwrap_or_default();
                app::open_file_search(query, window, cx);
            }
            4 => {
                if let Some(q) = text
                    && let Some(hit) = self.apps.read(cx).state.default_web_search(&q)
                    && platform::host::open_target(&hit.url, None, false).is_ok()
                {
                    app::dismiss(window, cx, false);
                }
            }
            5 => {
                app::dismiss(window, cx, false);
                app::open_translation(text, cx);
            }
            _ => {}
        }
    }

    fn change_portable_directory(
        &mut self,
        remove: Option<std::path::PathBuf>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.apps.update(cx, |list, cx| {
            list.loading = true;
            cx.notify();
        });
        let picker = remove.is_none().then(|| {
            cx.prompt_for_paths(PathPromptOptions {
                directories: true,
                files: false,
                multiple: false,
                prompt: Some(
                    crate::i18n::tr("添加便携应用文件夹", "Add portable apps folder").into(),
                ),
            })
        });
        self.directory_change = Some(cx.spawn_in(window, async move |view, cx| {
            let selection = if let Some(picker) = picker {
                picker
                    .await
                    .map_err(std::io::Error::other)
                    .and_then(|selection| {
                        selection.map_err(std::io::Error::other).map(|paths| {
                            paths
                                .and_then(|paths| paths.into_iter().next())
                                .map(launcher::DirectoryChange::Add)
                        })
                    })
            } else {
                Ok(remove.map(launcher::DirectoryChange::Remove))
            };
            let result = match selection {
                Ok(Some(change)) => cx
                    .background_spawn(async move {
                        launcher::index(
                            &crate::storage::data_directory()?,
                            &platform::programs_folders()?,
                            Some(change),
                        )
                    })
                    .await
                    .map(Some),
                Ok(None) => Ok(None),
                Err(error) => Err(error),
            };
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |view, cx| match result {
                    Ok(None) => view.apps.update(cx, |list, cx| {
                        list.loading = false;
                        cx.notify();
                    }),
                    Ok(Some(catalog)) => view.set_index(Ok(catalog), window, cx),
                    Err(error) => view.set_index(Err(error), window, cx),
                });
            });
        }));
    }
}

fn apply_appearance(_: &mut Window, cx: &mut App) {
    cx.defer(|cx| {
        let settings = app::host_settings(cx);
        app::window_host::WindowHost::apply_appearance(&settings, cx);
        cx.refresh_windows();
    });
}

impl Render for Launcher {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::i18n::refresh_placeholder!(
            self.alias_input,
            crate::i18n::tr("别名，例如 wx", "Alias e.g. wx"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.hotkey_input,
            crate::i18n::tr("快捷键，例如 Ctrl+Alt+1", "Hotkey e.g. Ctrl+Alt+1",),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.query_input,
            launcher_layout::search_placeholder(),
            window,
            cx
        );

        self.result_bands = launcher_layout::bands(self.apps.read(cx));
        let model = self.apps.read(cx);
        let loading = model.loading;
        let query_text = model.query.trim().to_owned();
        let selected_app = model.selected_app().map(|s| {
            (
                s.id(),
                s.name.clone(),
                s.path.clone(),
                model.state.is_pinned(&s.id()),
            )
        });
        let error = model.error.clone().or_else(|| {
            (!model.catalog_errors.is_empty()).then(|| model.catalog_errors.join("\n"))
        });
        let directories = self.portable_dirs.clone();
        let web_engine = model
            .state
            .match_web_search(&query_text)
            .map(|hit| hit.engine);
        let launcher = cx.weak_entity();
        let apps_entity = self.apps.clone();
        let palette = launcher_layout::Palette::new(cx);
        let dimensions = self.dimensions(window, cx);
        let result_view = self.render_results(dimensions.results, palette, cx);
        let show_footer = result_view.is_some();
        self.fit_window(dimensions, window, cx);
        div()
            .id("launcher")
            .key_context("PaneLauncher")
            .size_full()
            .flex()
            .flex_col()
.font(self.launcher_font(false, cx))
            .text_size(px(14.))
            .on_action(cx.listener(|view, _: &LauncherOpenSecondary, window, cx| {
                let query = view.apps.read(cx).query.clone();
                app::open_file_search(query, window, cx);
            }))
            .capture_key_down(cx.listener(|view, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                if view.handle_launcher_key(event, window, cx) { return; }
                if view.quick_link_form.is_some() { return; }
                if key.modifiers.alt && !key.modifiers.control && !key.modifiers.shift {
                    let slot = match key.key.as_str() {
                        "1" => Some(1),
                        "2" => Some(2),
                        "3" => Some(3),
                        "4" => Some(4),
                        "5" => Some(5),
                        _ => None,
                    };
                    if let Some(slot) = slot {
                        view.run_text_action(slot, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                        return;
                    }
                }
                if key.modifiers.control && !key.modifiers.alt && key.key.eq_ignore_ascii_case("p") {
                    view.apps.update(cx, |list, cx| {
                        if let Some(app_id) = list.selected_app().map(|s| s.id()) {
                            list.state.toggle_pin(&app_id);
                            list.persist_state(cx);
                            list.rebuild_rows();
                            cx.notify();
                        }
                    });
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .child(self.search_row(web_engine, palette, cx))
            .when(self.quick_link_form.is_some(), |panel| panel.child(self.render_quick_link(palette, cx)))
            .when(self.quick_link_form.is_none(), |panel| panel
                .when_some(result_view, |panel, results| panel.child(results))
                .when(show_footer, |panel| panel.child(self.footer(palette, cx).child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .when_some(selected_app.clone(), |bar, (app_id, name, path, pinned)| {
                                let apps_pin = apps_entity.clone();
                                let apps_hide = apps_entity.clone();
                                let launcher_for_app = launcher.clone();
                                let pin_id = app_id.clone();
                                let hide_id = app_id.clone();
                                let open_path = path.clone();
                                let admin_path = path.clone();
                                bar.child(
                                    Button::new("selected-app-actions")
                                        .ghost()
                                        .label(format!("{name} ▾"))
                                        .dropdown_menu(move |menu, _, _| {
                                            let apps_pin = apps_pin.clone();
                                            let apps_hide = apps_hide.clone();
                                            let launcher_for_app = launcher_for_app.clone();
                                            let pin_id = pin_id.clone();
                                            let hide_id = hide_id.clone();
                                            let open_path = open_path.clone();
                                            let admin_path = admin_path.clone();
                                            menu.item(
                                                PopupMenuItem::new(if pinned {
                                                    crate::i18n::tr("取消固定到首页（Ctrl+P）", "Unpin from home (Ctrl+P)")
                                                } else {
                                                    crate::i18n::tr("固定到首页（Ctrl+P）", "Pin to home (Ctrl+P)")
                                                })
                                                .on_click(move |_, _, cx| {
                                                    apps_pin.update(cx, |list, cx| {
                                                        list.state.toggle_pin(&pin_id);
                                                        list.persist_state(cx);
                                                        list.rebuild_rows();
                                                        cx.notify();
                                                    });
                                                }),
                                            )
                                            .item(
                                                PopupMenuItem::new(crate::i18n::tr("打开所在文件夹", "Open containing folder")).on_click(
                                                    move |_, _, _| {
                                                        let _ = platform::host::reveal_in_explorer(&open_path);
                                                    },
                                                ),
                                            )
                                            .item(
                                                PopupMenuItem::new(crate::i18n::tr("以管理员身份运行（Ctrl+Enter）", "Run as administrator (Ctrl+Enter)"))
                                                    .on_click(move |_, window, cx| {
                                                        if platform::host::open_target(
                                                            &admin_path.to_string_lossy(),
                                                            None,
                                                            true,
                                                        )
                                                        .is_ok()
                                                        {
                                                            app::dismiss(window, cx, false);
                                                        }
                                                    }),
                                            )
                                            .item(PopupMenuItem::new(crate::i18n::tr("设置别名或快捷键…", "Set alias / hotkey...")).on_click(
                                                {
                                                    let launcher = launcher_for_app.clone();
                                                    let app_id = app_id.clone();
                                                    let app_name = name.clone();
                                                    move |_, window, cx| {
                                                        let _ = launcher.update(cx, |view, cx| {
                                                            let state = &view.apps.read(cx).state;
                                                            let alias = state.aliases.get(&app_id).and_then(|v| v.first()).cloned().unwrap_or_default();
                                                            let hotkey = state.app_hotkeys.iter().find(|item| item.app_id == app_id)
                                                                .map(|item| item.spec.format()).unwrap_or_default();
                                                            view.alias_input.update(cx, |input,cx| input.set_value(alias,window,cx));
                                                            view.hotkey_input.update(cx, |input,cx| input.set_value(hotkey,window,cx));
                                                            view.editing_app =
                                                                Some((app_id.clone(), app_name.clone()));
                                                            cx.notify();
                                                        });
                                                    }
                                                },
                                            ))
                                            .item(PopupMenuItem::new(crate::i18n::tr("从启动器隐藏", "Hide from launcher")).on_click(
                                                move |_, _, cx| {
                                                    apps_hide.update(cx, |list, cx| {
                                                        list.state.hide(&hide_id);
                                                        list.persist_state(cx);
                                                        list.rebuild_rows();
                                                        cx.notify();
                                                    });
                                                },
                                            ))
                                        }),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_1()
                            .child(
                                Button::new("portable-directories")
                                    .icon(IconName::FolderOpen)
                                    .ghost()
                                    .disabled(loading)
                                    .tooltip(crate::i18n::tr("管理便携应用目录", "Manage portable apps folders"))
                                    .accessibility_label(crate::i18n::tr("管理便携应用目录", "Manage portable apps folders"))
                                    .dropdown_menu(move |menu, _, _| {
                                        let add = launcher.clone();
                                        let menu = menu.item(PopupMenuItem::new(crate::i18n::tr("添加文件夹", "Add folder")).on_click(
                                            move |_, window, cx| {
                                                let _ = add.update(cx, |launcher, cx| {
                                                    launcher.change_portable_directory(None, window, cx)
                                                });
                                            },
                                        ));
                                        directories.iter().fold(menu, |menu, path| {
                                            let launcher = launcher.clone();
                                            let path = path.clone();
                                            menu.item(
                                                PopupMenuItem::new(crate::i18n::tr_format!("移除 {}", "Remove {}", path.display()))
                                                    .on_click(move |_, window, cx| {
                                                        let _ = launcher.update(cx, |launcher, cx| {
                                                            launcher.change_portable_directory(
                                                                Some(path.clone()),
                                                                window,
                                                                cx,
                                                            )
                                                        });
                                                    }),
                                            )
                                        })
                                    }),
                            ),
                    ),
                )))
            .when_some(self.editing_app.clone(), |panel, (app_id, app_name)| {
                panel.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .px_1()
                        .child(div().text_xs().child(format!("{app_name}:")))
                        .child(div().w(px(110.)).child(crate::field_style::hover(&self.alias_input, Input::new(&self.alias_input))))
                        .child(div().w(px(125.)).child(crate::field_style::hover(&self.hotkey_input, Input::new(&self.hotkey_input))))
                        .child(Button::new("save-app-meta").label(crate::i18n::tr("保存", "Save")).on_click(
                            cx.listener(move |view, _, _, cx| {
                                let alias = view.alias_input.read(cx).value().trim().to_owned();
                                let hk_text = view.hotkey_input.read(cx).value().trim().to_owned();
                                let spec = if hk_text.is_empty() {
                                    None
                                } else {
                                    let parsed = HotkeySpec::parse(&hk_text);
                                    let error = match parsed {
                                        None => Some(crate::i18n::tr("快捷键无效，请输入组合键", "Enter a valid keyboard shortcut")),
                                        Some(key) if key == HotkeySpec::new(windows_sys::Win32::UI::Input::KeyboardAndMouse::MOD_WIN,u32::from(b'V'))
                                            || app::host_settings(cx).hotkeys.bindings().any(|spec| spec == key)
                                            || view.apps.read(cx).state.app_hotkeys.iter().any(|entry| entry.app_id != app_id && entry.spec == key)
                                            => Some(crate::i18n::tr("这个组合键已分配", "This shortcut is already assigned")),
                                        _ => None,
                                    };
                                    if let Some(error) = error {
                                        view.apps.update(cx, |list,cx| {
                                            list.error = Some(error.into());
                                            cx.notify();
                                        });
                                        return;
                                    }
                                    parsed
                                };
                                view.apps.update(cx, |list, cx| {
                                    list.error = None;
                                    list.state.set_primary_alias(&app_id, &alias);
                                    list.state.set_app_hotkey(app_id.clone(),app_name.clone(),spec);
                                    list.persist_state(cx);
                                    list.rebuild_rows();
                                    cx.notify();
                                });
                                cx.defer(app::reload_app_hotkeys);
                                view.editing_app = None;
                                cx.notify();
                            }),
                        ))
                        .child(Button::new("cancel-app-meta").icon(IconName::Close).ghost().on_click(
                            cx.listener(|view, _, _, cx| {
                                view.editing_app = None;
                                cx.notify();
                            }),
                        )),
                )
            })
            )
            .when_some(error, |panel, error| {
                panel.child(
                    div()
                        .id("launcher-status")
                        .role(Role::Status)
                        .aria_label(error.clone())
                        .px_3()
                        .text_sm()
                        .child(error),
                )
            })
    }
}

pub(crate) struct CardProbe;

impl Render for CardProbe {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().p_3().child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .child(crate::i18n::tr(
                    "spark233 桌面卡片预览",
                    "spark233 Desktop Card Preview",
                ))
                .child(
                    Button::new("close")
                        .icon(IconName::Close)
                        .ghost()
                        .accessibility_label(crate::i18n::tr("关闭", "Close"))
                        .tooltip(crate::i18n::tr("关闭", "Close"))
                        .on_click(|_, window, cx| app::close_probe(window, cx)),
                ),
        )
    }
}
