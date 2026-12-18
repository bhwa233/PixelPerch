use crate::{
    app,
    notes::service::{Command, Response},
    notes::{Attachment, Draft, Note, Version},
};
use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable, Selectable, StyledExt};
use gpui_kit::component::alert::Alert;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::empty::{Empty, EmptyDescription, EmptyHeader};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::menu::{DropdownMenu, PopupMenuItem};
use gpui_kit::component::text::TextView;
use gpui_kit::component::{ActiveTheme, Sizable};
use gpui_kit::prelude::*;
use gpui_kit::*;
use std::path::Path;
use std::time::{Duration, Instant};

// Match Pane's editing cadence and history policy in the notes design.
pub(crate) const AUTOSAVE_DELAY: Duration = Duration::from_millis(600);
pub(crate) const HISTORY_INTERVAL: Duration = Duration::from_secs(5 * 60);

enum EditorTarget {
    Existing(i64),
    New,
}

pub struct NotesPanel {
    notes: Vec<Note>,
    id: Option<i64>,
    title: Entity<InputState>,
    body: Entity<TextareaState>,
    category: Entity<InputState>,
    search: Entity<InputState>,
    category_filter: Option<String>,
    rename_category: Entity<InputState>,
    show_category_editor: bool,
    saved: Draft,
    deleted: bool,
    busy: bool,
    saving: bool,
    closing: bool,
    quitting: bool,
    autosave: Option<Task<()>>,
    last_checkpoint: Option<Instant>,
    versions: Option<Vec<Version>>,
    preview: usize,
    error: Option<String>,
    status: Option<String>,
    reminder: Option<i64>,
    custom_reminder: Entity<InputState>,
    choosing_reminder: bool,
    markdown_preview: bool,
    attachments: Vec<Attachment>,
    pending_open: Option<EditorTarget>,
    commands: async_channel::Sender<Command>,
    _title_changed: Subscription,
    _body_changed: Subscription,
    _body_observed: Subscription,
    _category_changed: Subscription,
    _search_changed: Subscription,
    _shortcuts: Subscription,
}

impl NotesPanel {
    pub(crate) fn refresh_after_sync(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.draft(cx) != self.saved {
            self.status = Some(crate::i18n::tr(
                "同步已更新便签，当前编辑内容已保留。保存后重新打开可查看远端版本。",
                "Notes were synced. Current edits were preserved. Save and reopen to review remote changes.",
            ).into());
            cx.notify();
            return;
        }
        self.submit(Command::Refresh(self.deleted), cx);
    }

    pub(crate) fn card_commands(&self) -> async_channel::Sender<Command> {
        self.commands.clone()
    }

    pub fn new(
        window: &mut Window,
        commands: async_channel::Sender<Command>,
        cx: &mut Context<Self>,
    ) -> Self {
        let title =
            cx.new(|cx| InputState::new(window, cx).placeholder(crate::i18n::tr("标题", "Title")));
        let body = cx
            .new(|cx| TextareaState::new(window, cx).placeholder(crate::i18n::tr("便签", "Note")));
        let category = cx
            .new(|cx| InputState::new(window, cx).placeholder(crate::i18n::tr("分类", "Category")));
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::tr("搜索便签", "Search notes"))
        });
        let rename_category = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::i18n::tr("分类名称", "Category name"))
        });
        let custom_reminder = cx
            .new(|cx| InputState::new(window, cx).placeholder(crate::i18n::tr("分钟", "Minutes")));
        let title_changed = cx.subscribe(&title, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.schedule_autosave(cx);
            }
        });
        let (body_changed, body_observed) = Self::observe_body(&body, cx);
        let category_changed = cx.subscribe(&category, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.schedule_autosave(cx);
            }
        });
        let search_changed = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let window_id = window.window_handle().window_id();
        let view = cx.weak_entity();
        let shortcuts = cx.intercept_keystrokes(move |event, window, cx| {
            let key = &event.keystroke;
            if window.window_handle().window_id() != window_id
                || key.modifiers
                    != (Modifiers {
                        control: true,
                        ..Modifiers::default()
                    })
                || event
                    .context_stack
                    .iter()
                    .any(|context| context.contains("PopupMenu"))
            {
                return;
            }
            if view
                .update(cx, |view, cx| {
                    match key.key.as_str() {
                        "n" => view.new_note(window, cx),
                        "s" => view.save(true, cx),
                        "w" => view.request_close(window, cx),
                        _ => return false,
                    }
                    true
                })
                .is_ok_and(|handled| handled)
            {
                window.prevent_default();
                cx.stop_propagation();
            }
        });
        Self {
            notes: Vec::new(),
            id: None,
            title,
            body,
            category,
            search,
            category_filter: None,
            rename_category,
            show_category_editor: false,
            saved: Draft::default(),
            deleted: false,
            busy: true,
            saving: false,
            closing: false,
            quitting: false,
            autosave: None,
            last_checkpoint: None,
            versions: None,
            preview: 0,
            error: None,
            status: None,
            reminder: None,
            custom_reminder,
            choosing_reminder: false,
            markdown_preview: false,
            attachments: Vec::new(),
            pending_open: None,
            commands,
            _title_changed: title_changed,
            _body_changed: body_changed,
            _body_observed: body_observed,
            _category_changed: category_changed,
            _search_changed: search_changed,
            _shortcuts: shortcuts,
        }
    }

    fn observe_body(
        body: &Entity<TextareaState>,
        cx: &mut Context<Self>,
    ) -> (Subscription, Subscription) {
        let changed = cx.subscribe(body, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change)
                && !this.id.is_some_and(|id| app::note_cards::editing(id, cx))
            {
                this.schedule_autosave(cx);
            }
        });
        let observed = cx.observe(body, |_, _, cx| cx.notify());
        (changed, observed)
    }

    pub fn editor_for(&self, id: i64) -> Option<Entity<TextareaState>> {
        (self.id == Some(id)).then(|| self.body.clone())
    }

    pub fn card_error(&mut self, error: String, cx: &mut Context<Self>) {
        self.error = Some(error);
        cx.notify();
    }

    fn bind_body(&mut self, body: Entity<TextareaState>, cx: &mut Context<Self>) {
        (self._body_changed, self._body_observed) = Self::observe_body(&body, cx);
        self.body = body;
    }

    fn draft(&self, cx: &App) -> Draft {
        Draft {
            title: self.title.read(cx).value().to_string(),
            body: if self.id.is_some_and(|id| app::note_cards::editing(id, cx)) {
                self.saved.body.clone()
            } else {
                self.body.read(cx).value().to_string()
            },
            category: self.category.read(cx).value().trim().to_owned(),
        }
    }

    fn load(&mut self, note: Option<Note>, window: &mut Window, cx: &mut Context<Self>) {
        let previous_is_pinned = self
            .id
            .and_then(|id| app::note_cards::editor(id, cx))
            .is_some();
        self.autosave = None;
        self.last_checkpoint = None;
        self.versions = None;
        self.id = note.as_ref().map(|note| note.id);
        self.reminder = None;
        self.choosing_reminder = false;
        self.attachments.clear();
        self.saved = note.map(|note| note.draft).unwrap_or_default();
        self.title.update(cx, |title, cx| {
            title.set_value(self.saved.title.clone(), window, cx)
        });
        if let Some(body) = self.id.and_then(|id| app::note_cards::editor(id, cx)) {
            self.bind_body(body, cx);
        } else {
            if previous_is_pinned {
                let body = cx.new(|cx| {
                    TextareaState::new(window, cx).placeholder(crate::i18n::tr("便签", "Note"))
                });
                self.bind_body(body, cx);
            }
            self.body.update(cx, |body, cx| {
                body.set_value(self.saved.body.clone(), window, cx)
            });
        }
        self.category.update(cx, |category, cx| {
            category.set_value(self.saved.category.clone(), window, cx)
        });
        self.error = None;
        self.status = None;
        if let Some(id) = self.id {
            if !self.deleted
                && let Err(error) = self.commands.try_send(Command::ReadReminder(id))
            {
                self.error = Some(error.to_string());
            }
            let _ = self.commands.try_send(Command::LoadAttachments(id));
        }
        cx.notify();
    }

    pub fn finished(
        &mut self,
        result: crate::storage::Result<Response>,
        command: &Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match command {
            Command::Refresh(_) => {
                self.busy = false;
                match result {
                    Ok(Response::Notes(notes)) => {
                        let can_reload = self.draft(cx) == self.saved;
                        let selected = notes.iter().find(|note| Some(note.id) == self.id).cloned();
                        self.notes = notes;
                        if can_reload && !self.id.is_some_and(|id| app::note_cards::editing(id, cx))
                        {
                            self.load(selected, window, cx);
                        }
                    }
                    Err(error) => self.error = Some(error.to_string()),
                    _ => unreachable!(),
                }
                cx.notify();
                return;
            }
            Command::ReadReminder(id) | Command::SetReminder(id, _) => {
                match result {
                    Ok(Response::Reminder(due)) => {
                        if self.id == Some(*id) {
                            self.reminder = due;
                        }
                        if matches!(command, Command::SetReminder(..)) {
                            self.choosing_reminder = false;
                        }
                    }
                    Err(error) => self.error = Some(error.to_string()),
                    _ => unreachable!(),
                }
                cx.notify();
                return;
            }
            Command::CardBody(_, title, body, _, _, _) => {
                match result {
                    Ok(Response::CardSaved(id, notes)) => {
                        if let Some(id) = id
                            && !self.deleted
                        {
                            self.notes = notes;
                            if self.id == Some(id) {
                                self.saved.body = body.clone();
                                if let Some(title) = title {
                                    self.saved.title = title.clone();
                                    self.title.update(cx, |input, cx| {
                                        input.set_value(title.clone(), window, cx)
                                    });
                                }
                            }
                        }
                    }
                    Err(error) => self.error = Some(error.to_string()),
                    _ => unreachable!(),
                }
                cx.notify();
                return;
            }
            Command::CardLayout(..) => {
                if let Err(error) = result {
                    self.error = Some(error.to_string());
                    cx.notify();
                }
                return;
            }
            Command::CreateNote(_, _) => {
                match result {
                    Ok(Response::Saved(_, notes)) => {
                        if !self.deleted {
                            self.notes = notes;
                        }
                    }
                    Err(error) => self.error = Some(error.to_string()),
                    _ => unreachable!(),
                }
                cx.notify();
                return;
            }
            Command::UnpinCard(_, _) => {
                return;
            }
            Command::LoadAttachments(_)
            | Command::AddAttachment(..)
            | Command::RemoveAttachment(..) => {
                match result {
                    Ok(Response::Attachments(id, items)) => {
                        if self.id == Some(id) {
                            self.attachments = items;
                        }
                    }
                    Err(error) => {
                        self.error = Some(error.to_string());
                    }
                    _ => unreachable!(),
                }
                cx.notify();
                return;
            }
            _ => {}
        }
        self.busy = false;
        self.saving = false;
        match result {
            Ok(Response::Saved(id, notes)) => {
                self.notes = notes;
                if let Command::Save(previous, draft, checkpoint) = command {
                    if previous.is_some() && *checkpoint && self.saved.body != draft.body {
                        self.last_checkpoint = Some(Instant::now());
                    }
                    self.id = Some(id);
                    self.saved = draft.clone();
                }
                if let Command::Metadata(_, draft) = command {
                    self.saved.title = draft.title.clone();
                    self.saved.category = draft.category.clone();
                }
                app::note_cards::sync_title(id, self.saved.title.clone(), cx);
                app::note_capsules::refresh_note(id, cx);
                self.error = None;
                if self.closing {
                    if self.saveable(&self.draft(cx)) {
                        self.save(false, cx);
                    } else {
                        self.request_close(window, cx);
                    }
                } else if self.autosave.is_none() && self.draft(cx) != self.saved {
                    self.schedule_autosave(cx);
                }
            }
            Ok(Response::Notes(notes)) => {
                self.notes = notes;
                if let Command::List(deleted) = command {
                    self.deleted = *deleted;
                    self.category_filter = None;
                }
                if let Command::Category(_, to, _) = command {
                    self.category_filter = Some(to.clone());
                    self.show_category_editor = false;
                }
                let selected = match command {
                    Command::Restore(id, ..) => self.notes.iter().find(|note| note.id == *id),
                    Command::Category(..) => {
                        self.notes.iter().find(|note| Some(note.id) == self.id)
                    }
                    _ => self.notes.first(),
                };
                self.load(selected.cloned(), window, cx);
                if let Command::Restore(id, ..) = command {
                    if !app::note_cards::editing(*id, cx) {
                        self.body.update(cx, |body, cx| {
                            body.set_value(self.saved.body.clone(), window, cx)
                        });
                    }
                    app::note_capsules::refresh_note(*id, cx);
                }
                if let Command::Recycle(id, true) = command {
                    app::note_capsules::remove_from_queue(*id, cx);
                    app::note_cards::close(*id, cx);
                }
                if self.closing {
                    self.request_close(window, cx);
                }
            }
            Ok(Response::Versions(versions)) => {
                self.versions = Some(versions);
                self.preview = 0;
                self.error = None;
                if self.closing {
                    self.request_close(window, cx);
                }
            }
            Ok(Response::Imported(notes, first, status)) => {
                self.notes = notes;
                if let Some(id) = first {
                    let selected = self.notes.iter().find(|note| note.id == id).cloned();
                    self.load(selected, window, cx);
                }
                self.status = Some(status);
                if self.closing {
                    self.request_close(window, cx);
                }
            }
            Ok(Response::Exported) => {
                self.status = Some(crate::i18n::tr("TXT 已保存", "TXT saved").to_owned());
                if self.closing {
                    self.request_close(window, cx);
                }
            }
            Ok(
                Response::CardSaved(..)
                | Response::LayoutSaved
                | Response::Reminder(_)
                | Response::Attachments(..),
            ) => {
                unreachable!()
            }
            Err(error) => {
                if self.quitting && !crate::platform::visible(window) {
                    app::show_notes(window, cx);
                }
                if self.quitting {
                    app::recover_after_failed_quit(cx);
                }
                self.closing = false;
                self.quitting = false;
                self.pending_open = None;
                self.error = Some(error.to_string());
            }
        }
        if !self.busy
            && !self.closing
            && let Some(target) = self.pending_open.take()
        {
            self.open_editor(target, window, cx);
        }
        cx.notify();
    }

    pub fn open_note(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.open_editor(EditorTarget::Existing(id), window, cx);
    }

    pub(crate) fn new_note(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_editor(EditorTarget::New, window, cx);
    }

    fn open_editor(&mut self, target: EditorTarget, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.saveable(&self.draft(cx)) {
            self.pending_open = Some(target);
            if !self.busy {
                self.save(true, cx);
            }
            return;
        }
        if self.deleted {
            self.pending_open = Some(target);
            self.submit(Command::List(false), cx);
            return;
        }
        match target {
            EditorTarget::Existing(id) => {
                if let Some(note) = self.notes.iter().find(|note| note.id == id).cloned() {
                    self.load(Some(note), window, cx);
                }
            }
            EditorTarget::New => {
                self.load(None, window, cx);
                self.title.update(cx, |input, cx| input.focus(window, cx));
            }
        }
    }

    fn set_reminder(&mut self, due: Option<i64>, cx: &mut Context<Self>) {
        if let Some(id) = self.id
            && let Err(error) = self.commands.try_send(Command::SetReminder(id, due))
        {
            self.error = Some(error.to_string());
        }
        cx.notify();
    }

    fn submit(&mut self, command: Command, cx: &mut Context<Self>) {
        let saving = matches!(&command, Command::Save(..));
        if self.commands.try_send(command).is_ok() {
            self.busy = true;
            self.saving = saving;
        } else {
            if self.quitting {
                app::recover_after_failed_quit(cx);
            }
            self.closing = false;
            self.quitting = false;
            self.error = Some("Notes storage is unavailable".to_owned());
        }
        cx.notify();
    }

    fn schedule_autosave(&mut self, cx: &mut Context<Self>) {
        if !self.deleted && self.versions.is_none() && self.draft(cx) != self.saved {
            let delay = cx.background_executor().timer(AUTOSAVE_DELAY);
            self.autosave = Some(cx.spawn(async move |view, cx| {
                delay.await;
                let _ = view.update(cx, |view, cx| {
                    view.autosave = None;
                    view.save(false, cx);
                });
            }));
        }
        cx.notify();
    }

    fn saveable(&self, draft: &Draft) -> bool {
        !self.deleted
            && *draft != self.saved
            && (self.id.is_some()
                || !draft.title.trim().is_empty()
                || !draft.body.trim().is_empty())
    }

    fn save(&mut self, explicit: bool, cx: &mut Context<Self>) {
        let draft = self.draft(cx);
        if !self.busy && self.saveable(&draft) {
            self.autosave = None;
            let checkpoint = explicit
                || self
                    .last_checkpoint
                    .is_none_or(|at| at.elapsed() >= HISTORY_INTERVAL);
            let command = match self.id {
                Some(id) if app::note_cards::editing(id, cx) => Command::Metadata(id, draft),
                id => Command::Save(id, draft, checkpoint),
            };
            self.submit(command, cx);
        }
    }

    pub fn request_close(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.closing = true;
        if !self.busy {
            if self.saveable(&self.draft(cx)) {
                self.save(true, cx);
            } else {
                self.autosave = None;
                self.closing = false;
                self.versions = None;
                self.last_checkpoint = None;
                if self.quitting {
                    self.quitting = false;
                    if let Err(error) = self.commands.try_send(Command::FinishQuit) {
                        app::recover_after_failed_quit(cx);
                        crate::platform::startup_error(error.to_string(), cx).detach();
                    }
                } else {
                    app::dismiss(window, cx, true);
                }
                cx.notify();
            }
        }
    }

    pub fn request_quit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.quitting = true;
        self.request_close(window, cx);
    }

    fn choose_document(
        &mut self,
        dialog: impl Future<Output = Result<Option<Command>, String>> + 'static,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.error = None;
        self.status = None;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = dialog.await;
            let _ = cx.update(|window, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.busy = false;
                    match result {
                        Ok(Some(command)) => this.submit(command, cx),
                        Ok(None) => {
                            if this.closing {
                                this.request_close(window, cx);
                            }
                        }
                        Err(error) => {
                            if this.quitting {
                                app::recover_after_failed_quit(cx);
                            }
                            this.error = Some(error);
                            this.closing = false;
                            this.quitting = false;
                        }
                    }
                    cx.notify();
                });
            });
        })
        .detach();
    }

    fn render_category_filter(&self, disabled: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let panel = cx.weak_entity();
        let label = self.category_filter.as_deref().map_or(
            crate::i18n::tr("全部分类", "All categories"),
            |name| {
                if name.is_empty() {
                    crate::i18n::tr("未分类", "Uncategorized")
                } else {
                    name
                }
            },
        );
        Button::new("category-filter")
            .label(label.to_owned())
            .accessibility_label(crate::i18n::tr(
                "按分类筛选便签",
                "Filter notes by category",
            ))
            .ghost()
            .disabled(disabled)
            .dropdown_menu(move |menu, _, cx| {
                let Some(view) = panel.upgrade() else {
                    return menu;
                };
                let mut choices: Vec<_> = view
                    .read(cx)
                    .notes
                    .iter()
                    .map(|note| note.draft.category.clone())
                    .filter(|name| !name.is_empty())
                    .collect();
                choices.sort_unstable();
                choices.dedup();
                std::iter::once((
                    None,
                    crate::i18n::tr("全部分类", "All categories").to_owned(),
                ))
                .chain(std::iter::once((
                    Some(String::new()),
                    crate::i18n::tr("未分类", "Uncategorized").to_owned(),
                )))
                .chain(
                    choices
                        .iter()
                        .cloned()
                        .map(|name| (Some(name.clone()), name)),
                )
                .fold(menu, |menu, (choice, text)| {
                    let panel = panel.clone();
                    menu.item(PopupMenuItem::new(text).on_click(move |_, _, cx| {
                        let _ = panel.update(cx, |panel, cx| {
                            panel.category_filter = choice.clone();
                            panel.show_category_editor = false;
                            cx.notify();
                        });
                    }))
                })
            })
    }

    fn render_history(&self, versions: &[Version], cx: &mut Context<Self>) -> impl IntoElement {
        let selected = versions.get(self.preview);
        let restore = self.id.zip(selected.map(|version| version.id));
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .gap_3()
            .child(
                div()
                    .id("note-versions")
                    .w(px(190.))
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(versions.iter().enumerate().map(|(index, version)| {
                        Button::new(("version", index))
                            .label(version.saved.clone())
                            .ghost()
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.preview = index;
                                cx.notify();
                            }))
                    })),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("back")
                                    .label(crate::i18n::tr("返回", "Back"))
                                    .ghost()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.versions = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("restore-version")
                                    .label(crate::i18n::tr("恢复版本", "Restore version"))
                                    .disabled(restore.is_none() || self.busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some((note, version)) = restore {
                                            this.submit(
                                                Command::Restore(note, version, this.saved.clone()),
                                                cx,
                                            );
                                        }
                                    })),
                            ),
                    )
                    .when_some(selected, |pane, version| {
                        pane.child(div().font_semibold().child(version.title.clone()))
                            .child(
                                div()
                                    .id("version-body")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .children(
                                        version.body.split('\n').map(|line| {
                                            div().min_h(px(19.)).child(line.to_owned())
                                        }),
                                    ),
                            )
                    })
                    .when(versions.is_empty(), |pane| {
                        pane.child(crate::i18n::tr("没有历史版本", "No previous versions"))
                    }),
            )
    }
}

impl Render for NotesPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::i18n::refresh_placeholder!(
            self.custom_reminder,
            crate::i18n::tr("分钟", "Minutes"),
            window,
            cx
        );

        crate::i18n::refresh_placeholder!(
            self.category,
            crate::i18n::tr("分类", "Category"),
            window,
            cx
        );

        crate::i18n::refresh_placeholder!(self.title, crate::i18n::tr("标题", "Title"), window, cx);
        crate::i18n::refresh_placeholder!(
            self.search,
            crate::i18n::tr("搜索便签", "Search notes"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(
            self.rename_category,
            crate::i18n::tr("分类名称", "Category name"),
            window,
            cx
        );
        crate::i18n::refresh_placeholder!(self.body, crate::i18n::tr("便签", "Note"), window, cx);

        let draft = self.draft(cx);
        let dirty = self.saveable(&draft);
        let disabled = self.busy || dirty;
        let deleted = self.deleted;
        let can_save = !self.busy && dirty;
        let on_card = self.id.is_some_and(|id| app::note_cards::editing(id, cx));
        let manager = cx.weak_entity();
        let reminder = self.reminder;
        let query = self.search.read(cx).value().trim().to_lowercase();
        let active_category = self.category_filter.clone();
        let managed = active_category
            .as_ref()
            .filter(|name| !name.is_empty())
            .cloned();
        if let Some(versions) = &self.versions {
            return div()
                .size_full()
                .bg(cx.theme().background)
                .p_4()
                .flex()
                .flex_col()
                .gap_3()
                .child(crate::i18n::tr("版本历史", "Version history"))
                .child(self.render_history(versions, cx))
                .when_some(self.error.clone(), |panel, error| {
                    panel.child(div().text_sm().child(error))
                });
        }
        let note_actions = |cx: &mut Context<Self>| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .child(
                    Button::new("note-reminder")
                        .icon(IconName::Clock)
                        .ghost()
                        .tooltip(crate::i18n::tr("便签提醒", "Note reminder"))
                        .accessibility_label(crate::i18n::tr("便签提醒", "Note reminder"))
                        .disabled(disabled || deleted || self.id.is_none())
                        .dropdown_menu(move |menu, _, _| {
                            let menu = if let Some(time) =
                                reminder.and_then(|due| chrono::DateTime::from_timestamp(due, 0))
                            {
                                menu.item(PopupMenuItem::new(crate::i18n::tr_format!(
                                    "到期时间 {}",
                                    "Due {}",
                                    time.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M")
                                )))
                            } else {
                                menu
                            };
                            let menu = [
                                (10, crate::i18n::tr("10 分钟后", "In 10 minutes")),
                                (15, crate::i18n::tr("15 分钟后", "In 15 minutes")),
                                (30, crate::i18n::tr("30 分钟后", "In 30 minutes")),
                                (60, crate::i18n::tr("1 小时后", "In 1 hour")),
                                (180, crate::i18n::tr("3 小时后", "In 3 hours")),
                            ]
                            .into_iter()
                            .fold(menu, |menu, (minutes, label)| {
                                let manager = manager.clone();
                                menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                                    let _ = manager.update(cx, |view, cx| {
                                        view.set_reminder(
                                            Some(chrono::Utc::now().timestamp() + minutes * 60),
                                            cx,
                                        );
                                    });
                                }))
                            });
                            let custom = manager.clone();
                            let cancel = manager.clone();
                            let menu = [
                                (true, crate::i18n::tr("明天晚上", "Tomorrow evening")),
                                (false, crate::i18n::tr("明天早晨", "Tomorrow morning")),
                            ]
                            .into_iter()
                            .fold(menu, |menu, (evening, label)| {
                                let manager = manager.clone();
                                menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                                    let _ = manager.update(cx, |view, cx| {
                                        if let Some(due) = app::note_reminders::next_local_preset(
                                            chrono::Local::now().naive_local(),
                                            evening,
                                        ) {
                                            view.set_reminder(Some(due), cx);
                                        } else {
                                            view.card_error(
                                                "The selected local time is unavailable".to_owned(),
                                                cx,
                                            );
                                        }
                                    });
                                }))
                            });
                            let menu = menu.item(
                                PopupMenuItem::new(crate::i18n::tr("自定义延迟", "Custom delay"))
                                    .on_click(move |_, window, cx| {
                                        let _ = custom.update(cx, |view, cx| {
                                            view.choosing_reminder = true;
                                            view.custom_reminder.update(cx, |input, cx| {
                                                input.set_value("", window, cx);
                                                input.focus(window, cx);
                                            });
                                            cx.notify();
                                        });
                                    }),
                            );
                            if reminder.is_some() {
                                menu.item(
                                    PopupMenuItem::new(crate::i18n::tr(
                                        "取消提醒",
                                        "Cancel reminder",
                                    ))
                                    .on_click(
                                        move |_, _, cx| {
                                            let _ = cancel
                                                .update(cx, |view, cx| view.set_reminder(None, cx));
                                        },
                                    ),
                                )
                            } else {
                                menu
                            }
                        }),
                )
                .child(
                    Button::new("pin-note")
                        .icon(IconName::Pin)
                        .ghost()
                        .tooltip(crate::i18n::tr("固定便签到桌面", "Pin note to desktop"))
                        .accessibility_label(crate::i18n::tr(
                            "固定便签到桌面",
                            "Pin note to desktop",
                        ))
                        .disabled(disabled || deleted || self.id.is_none())
                        .on_click(cx.listener(|view, _, _, cx| {
                            if let Some(id) = view.id {
                                let note = Note {
                                    id,
                                    draft: view.saved.clone(),
                                };
                                let body = view.body.clone();
                                let commands = view.commands.clone();
                                let manager = cx.weak_entity();
                                cx.defer(move |cx| {
                                    if let Err(error) = app::note_cards::display(
                                        note,
                                        Some(body),
                                        None,
                                        commands,
                                        cx,
                                    ) {
                                        let _ = manager
                                            .update(cx, |view, cx| view.card_error(error, cx));
                                    }
                                });
                            }
                        })),
                )
                .child(
                    Button::new("markdown-preview")
                        .label(if self.markdown_preview {
                            crate::i18n::tr("编辑", "Edit")
                        } else {
                            crate::i18n::tr("预览", "Preview")
                        })
                        .ghost()
                        .tooltip(crate::i18n::tr(
                            "切换 Markdown 预览",
                            "Toggle Markdown preview",
                        ))
                        .disabled(disabled)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.markdown_preview = !this.markdown_preview;
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("attach-image")
                        .label(crate::i18n::tr("添加附件", "Attach"))
                        .ghost()
                        .tooltip(crate::i18n::tr("为便签添加图片", "Attach image to note"))
                        .disabled(disabled || deleted || self.id.is_none())
                        .on_click(cx.listener(|this, _, window, cx| {
                            let Some(note_id) = this.id else {
                                return;
                            };
                            let pick = cx.prompt_for_paths(PathPromptOptions {
                                files: true,
                                directories: false,
                                multiple: false,
                                prompt: Some(crate::i18n::tr("添加图片", "Attach image").into()),
                            });
                            this.choose_document(
                                async move {
                                    pick.await
                                        .map_err(|error| error.to_string())?
                                        .map(|paths| {
                                            paths
                                                .and_then(|mut list| list.pop())
                                                .map(|path| Command::AddAttachment(note_id, path))
                                        })
                                        .map_err(|error| error.to_string())
                                },
                                window,
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new("import-note")
                        .icon(IconName::Upload)
                        .ghost()
                        .tooltip(crate::i18n::tr("导入 TXT", "Import TXT"))
                        .accessibility_label(crate::i18n::tr("导入 TXT", "Import TXT"))
                        .disabled(disabled || deleted)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let pick = cx.prompt_for_paths(PathPromptOptions {
                                files: true,
                                directories: false,
                                multiple: true,
                                prompt: Some(crate::i18n::tr("导入 TXT", "Import TXT").into()),
                            });
                            this.choose_document(
                                async move {
                                    pick.await
                                        .map_err(|error| error.to_string())?
                                        .map(|paths| paths.map(Command::Import))
                                        .map_err(|error| error.to_string())
                                },
                                window,
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new("export-note")
                        .icon(IconName::Download)
                        .ghost()
                        .tooltip(crate::i18n::tr("另存为 TXT", "Save TXT as"))
                        .accessibility_label(crate::i18n::tr("另存为 TXT", "Save TXT as"))
                        .disabled(disabled || deleted || self.id.is_none())
                        .on_click(cx.listener(|this, _, window, cx| {
                            let body = this.saved.body.clone();
                            let suggestion =
                                crate::notes::suggested_file_name(&this.saved.title, &body);
                            let pick = cx.prompt_for_new_path(Path::new(""), Some(&suggestion));
                            this.choose_document(
                                async move {
                                    pick.await
                                        .map_err(|error| error.to_string())?
                                        .map(|path| path.map(|path| Command::Export(path, body)))
                                        .map_err(|error| error.to_string())
                                },
                                window,
                                cx,
                            );
                        })),
                )
        };
        let toolbar = |actions: Div, cx: &mut Context<Self>| {
            actions
                .child(
                    Button::new("new")
                        .primary()
                        .small()
                        .icon(IconName::Plus)
                        .label(crate::i18n::tr("新建", "New"))
                        .tooltip(crate::i18n::tr("新建便签", "New note"))
                        .accessibility_label(crate::i18n::tr("新建便签", "New note"))
                        .disabled(disabled || deleted)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.new_note(window, cx);
                        })),
                )
                .child(
                    Button::new("save")
                        .icon(IconName::Save)
                        .ghost()
                        .tooltip(crate::i18n::tr("保存便签", "Save note"))
                        .accessibility_label(crate::i18n::tr("保存便签", "Save note"))
                        .disabled(!can_save)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.save(true, cx);
                        })),
                )
                .child(
                    Button::new("history")
                        .icon(IconName::Clock)
                        .ghost()
                        .tooltip(crate::i18n::tr("版本历史", "Version history"))
                        .accessibility_label(crate::i18n::tr("版本历史", "Version history"))
                        .disabled(disabled || deleted || self.id.is_none())
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(id) = this.id {
                                this.submit(Command::History(id), cx);
                            }
                        })),
                )
                .child(
                    Button::new("recycle")
                        .icon(if deleted {
                            IconName::RotateCcw
                        } else {
                            IconName::Trash
                        })
                        .ghost()
                        .tooltip(if deleted {
                            crate::i18n::tr("恢复便签", "Restore note")
                        } else {
                            crate::i18n::tr("移至回收站", "Move to recycle bin")
                        })
                        .accessibility_label(if deleted {
                            crate::i18n::tr("恢复便签", "Restore note")
                        } else {
                            crate::i18n::tr("移至回收站", "Move to recycle bin")
                        })
                        .disabled(disabled || self.id.is_none())
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(id) = this.id {
                                this.submit(Command::Recycle(id, !this.deleted), cx);
                            }
                        })),
                )
                .child(
                    Button::new("switch")
                        .label(if deleted {
                            crate::i18n::tr("便签", "Notes")
                        } else {
                            crate::i18n::tr("回收站", "Recycle bin")
                        })
                        .ghost()
                        .disabled(disabled)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.submit(Command::List(!this.deleted), cx)
                        })),
                )
                .child(app::chrome::window_caption_controls(
                    "notes-win",
                    window,
                    false,
                ))
                .child(
                    Button::new("close")
                        .icon(IconName::X)
                        .ghost()
                        .tooltip(crate::i18n::tr("关闭", "Close"))
                        .accessibility_label(crate::i18n::tr("关闭便签", "Close notes"))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.request_close(window, cx)),
                        ),
                )
        };
        crate::ui::form_with_tab_navigation()
            .size_full()
            .bg(cx.theme().background)
            .flex()
            .flex_col()
            .child(
                app::chrome::secondary_header(
                    IconName::FileText,
                    if deleted {
                        crate::i18n::tr("回收站", "Recycle bin")
                    } else {
                        crate::i18n::tr("便签", "Notes")
                    },
                    cx,
                )
                .child(toolbar(note_actions(cx), cx)),
            )
            .when(self.choosing_reminder, |pane| {
                pane.child(
                    div()
                        .px_4()
                        .py_2()
                        .border_b_1()
                        .border_color(cx.theme().border)
                        .bg(cx.theme().group_box)
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(crate::field_style::hover(&self.custom_reminder, Input::new(&self.custom_reminder)))
                        .child(
                            Button::new("save-reminder-delay")
                                .label(crate::i18n::tr("设置提醒", "Set reminder"))
                                .on_click(cx.listener(|view, _, _, cx| {
                                    let minutes =
                                        view.custom_reminder.read(cx).value().trim().parse::<i64>();
                                    // Keep the original note reminder's custom-delay range of one year.
                                    const MAX_MINUTES: i64 = 365 * 24 * 60;
                                    if let Ok(minutes) = minutes
                                        && (1..=MAX_MINUTES).contains(&minutes)
                                    {
                                        view.set_reminder(
                                            Some(chrono::Utc::now().timestamp() + minutes * 60),
                                            cx,
                                        );
                                    } else {
                                        view.card_error(
                                            crate::i18n::tr_format!(
                                                "请输入 1 至 {MAX_MINUTES} 分钟",
                                                "Use 1 to {MAX_MINUTES} minutes"
                                            ),
                                            cx,
                                        );
                                    }
                                })),
                        )
                        .child(
                            Button::new("cancel-reminder-delay")
                                .label(crate::i18n::tr("取消", "Cancel"))
                                .ghost()
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.choosing_reminder = false;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex_1()
                    .min_h_0()
                    .flex()
                    .child(
                        div()
                            .w(px(240.))
                            .flex_shrink_0()
                            .bg(cx.theme().sidebar)
                            .border_r_1()
                            .border_color(cx.theme().border)
                            .p_3()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(crate::field_style::hover(&self.search, Input::new(&self.search)))
                            .child(self.render_category_filter(disabled, cx))
                            .when_some(managed.clone(), |sidebar, name| {
                                sidebar.child(if self.show_category_editor {
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .child(div().flex_1().min_w_0().child(
                                            crate::field_style::hover(&self.rename_category, Input::new(&self.rename_category).disabled(disabled)),
                                        ))
                                        .child(
                                            Button::new("apply-category-name")
                                                .icon(IconName::Check)
                                                .ghost()
                                                .tooltip(crate::i18n::tr(
                                                    "保存分类名称",
                                                    "Save category name",
                                                ))
                                                .accessibility_label(crate::i18n::tr(
                                                    "保存分类名称",
                                                    "Save category name",
                                                ))
                                                .disabled(disabled)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let updated = this
                                                        .rename_category
                                                        .read(cx)
                                                        .value()
                                                        .trim()
                                                        .to_owned();
                                                    if !updated.is_empty() {
                                                        this.submit(
                                                            Command::Category(
                                                                name.clone(),
                                                                updated,
                                                                this.deleted,
                                                            ),
                                                            cx,
                                                        );
                                                    }
                                                })),
                                        )
                                        .child(
                                            Button::new("cancel-category-name")
                                                .icon(IconName::X)
                                                .ghost()
                                                .tooltip(crate::i18n::tr(
                                                    "取消重命名",
                                                    "Cancel rename",
                                                ))
                                                .accessibility_label(crate::i18n::tr(
                                                    "取消重命名",
                                                    "Cancel rename",
                                                ))
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.show_category_editor = false;
                                                    cx.notify();
                                                })),
                                        )
                                } else {
                                    let remove_name = name.clone();
                                    div()
                                        .flex()
                                        .gap_1()
                                        .child(
                                            Button::new("rename-category")
                                                .icon(IconName::Pencil)
                                                .ghost()
                                                .tooltip(crate::i18n::tr(
                                                    "重命名分类",
                                                    "Rename category",
                                                ))
                                                .accessibility_label(crate::i18n::tr(
                                                    "重命名分类",
                                                    "Rename category",
                                                ))
                                                .disabled(disabled)
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.rename_category.update(
                                                            cx,
                                                            |input, cx| {
                                                                input.set_value(
                                                                    name.clone(),
                                                                    window,
                                                                    cx,
                                                                );
                                                                input.focus(window, cx);
                                                            },
                                                        );
                                                        this.show_category_editor = true;
                                                        cx.notify();
                                                    },
                                                )),
                                        )
                                        .child(
                                            Button::new("remove-category")
                                                .icon(IconName::X)
                                                .ghost()
                                                .tooltip(crate::i18n::tr(
                                                    "从便签中移除分类",
                                                    "Remove category from its notes",
                                                ))
                                                .accessibility_label(crate::i18n::tr(
                                                    "移除分类",
                                                    "Remove category",
                                                ))
                                                .disabled(disabled)
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.submit(
                                                        Command::Category(
                                                            remove_name.clone(),
                                                            String::new(),
                                                            this.deleted,
                                                        ),
                                                        cx,
                                                    );
                                                })),
                                        )
                                })
                            })
                            .child(
                                div()
                                    .id("notes-list")
                                    .flex_1()
                                    .min_h_0()
                                    .overflow_y_scroll()
                                    .flex()
                                    .flex_col()
                                    .children(
                                        self.notes
                                            .iter()
                                            .filter(|note| {
                                                active_category
                                                    .as_ref()
                                                    .is_none_or(|name| note.draft.category == *name)
                                                    && (note
                                                        .draft
                                                        .title
                                                        .to_lowercase()
                                                        .contains(&query)
                                                        || note
                                                            .draft
                                                            .body
                                                            .to_lowercase()
                                                            .contains(&query)
                                                        || note
                                                            .draft
                                                            .category
                                                            .to_lowercase()
                                                            .contains(&query))
                                            })
                                            .cloned()
                                            .map(|note| {
                                                let label = if note.draft.title.is_empty() {
                                                    crate::i18n::tr("无标题", "Untitled").to_owned()
                                                } else {
                                                    note.draft.title.clone()
                                                };
                                                Button::new(("note", note.id as usize))
                                                    .label(label)
                                                    .justify_start()
                                                    .selected(self.id == Some(note.id))
                                                    .when(self.id != Some(note.id), |b| b.ghost())
                                                    .disabled(disabled)
                                                    .on_click(cx.listener(
                                                        move |this, _, window, cx| {
                                                            this.load(
                                                                Some(note.clone()),
                                                                window,
                                                                cx,
                                                            );
                                                        },
                                                    ))
                                            }),
                                    )
                                    .when(self.notes.is_empty(), |list| {
                                        list.child(Empty::new().header(
                                            EmptyHeader::new().description(
                                                EmptyDescription::new().child(crate::i18n::tr(
                                                    "暂无便签",
                                                    "No notes yet",
                                                )),
                                            ),
                                        ))
                                    }),
                            ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .p_4()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                crate::field_style::hover(&self.title, Input::new(&self.title)
                                    .disabled(deleted || self.busy && !self.saving)),
                            )
                            .child(
                                div()
                                    .id("note-body")
                                    .flex_1()
                                    .min_h_0()
                                    .when(!on_card && !self.markdown_preview, |pane| {
                                        pane.child(
                                            crate::field_style::hover(&self.body, Textarea::new(&self.body)
                                                .size_full()
                                                .disabled(deleted || self.busy && !self.saving)),
                                        )
                                    })
                                    .when(!on_card && self.markdown_preview, |pane| {
                                        pane.child(
                                            div()
                                                .id("note-md-preview")
                                                .size_full()
                                                .overflow_y_scroll()
                                                .p_2()
                                                .child(TextView::markdown(
                                                    "note-md-content",
                                                    self.body.read(cx).value().to_string(),
                                                )),
                                        )
                                    })
                                    .when(on_card, |pane| {
                                        pane.flex()
                                            .flex_col()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .id("card-note-preview")
                                                    .flex_1()
                                                    .min_h_0()
                                                    .overflow_y_scroll()
                                                    .child(self.body.read(cx).value()),
                                            )
                                            .child(
                                                Button::new("edit-note-here")
                                                    .label(crate::i18n::tr("在此编辑", "Edit here"))
                                                    .on_click(cx.listener(
                                                        |view, _, window, cx| {
                                                            if let Some(id) = view.id {
                                                                app::note_cards::edit_in_manager(
                                                                    id, cx,
                                                                );
                                                                view.body.update(cx, |body, cx| {
                                                                    body.focus(window, cx)
                                                                });
                                                                cx.notify();
                                                            }
                                                        },
                                                    )),
                                            )
                                    }),
                            )
                            .when(!self.attachments.is_empty(), |col| {
                                let note_id = self.id;
                                col.child(
                                    div()
                                        .id("note-attachments")
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_2()
                                        .children(self.attachments.iter().map(|att| {
                                            let att_id = att.id;
                                            let attachment = att.clone();
                                            let path = att.path.clone();
                                            div()
                                                .relative()
                                                .flex()
                                                .items_center()
                                                .gap_1()
                                                .child(
                                                    img(path)
                                                        .w(px(56.))
                                                        .h(px(40.))
                                                        .object_fit(ObjectFit::Cover),
                                                )
                                                .when_some(note_id, |item, nid| {
                                                    item.child(
                                                        Button::new(("rm-att", att_id as usize))
                                                            .icon(IconName::X)
                                                            .ghost()
                                                            .tooltip(crate::i18n::tr(
                                                                "移除附件",
                                                                "Remove attachment",
                                                            ))
                                                            .on_click(cx.listener(
                                                                move |this, _, _, cx| {
                                                                    if let Err(error) = this.commands.try_send(
                                                                        Command::RemoveAttachment(nid, attachment.clone()),
                                                                    ) {
                                                                        this.error = Some(error.to_string());
                                                                        cx.notify();
                                                                    }
                                                                },
                                                            )),
                                                    )
                                                })
                                        })),
                                )
                            })
                            .child(
                                crate::field_style::hover(&self.category, Input::new(&self.category)
                                    .disabled(deleted || self.busy && !self.saving)),
                            ),
                    ),
            )
            .when_some(
                self.error.clone().or_else(|| self.status.clone()),
                |panel, error| {
                    panel.child(
                        div()
                            .px_4()
                            .pb_2()
                            .child(Alert::info("notes-status-alert", error)),
                    )
                },
            )
            .child(
                app::chrome::secondary_footer(cx)
                    .child(if self.saving {
                        crate::i18n::tr("正在保存…", "Saving...")
                    } else if dirty {
                        crate::i18n::tr("未保存更改", "Unsaved changes")
                    } else {
                        crate::i18n::tr("已自动保存", "Saved automatically")
                    })
                    .child(crate::i18n::tr_format!(
                        "共 {} 条便签",
                        "{} notes",
                        self.notes.len()
                    )),
            )
    }
}
