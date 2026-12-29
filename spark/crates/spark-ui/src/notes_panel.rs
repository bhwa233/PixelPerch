//! Notes service bindings and edit lifecycle shared with desktop cards.
mod view;
use crate::{
    app,
    notes::service::{Command, Response},
    notes::{Attachment, Draft, Note, Version},
};
use gpui_kit::assets::IconName;
use gpui_kit::base::{Disableable, StyledExt};

use gpui_kit::component::button::{Button, ButtonVariants};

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

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Scope {
    #[default]
    All,
    Desktop,
    Reminders,
}

pub struct NotesPanel {
    scope: Scope,
    collapse_sidebar: bool,
    folders_overlay: bool,
    reminder_date: Entity<InputState>,
    reminder_time: Entity<InputState>,
    reminder_error: Option<String>,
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
    // None shows the current saved note, Some(index) a read-only snapshot.
    preview: Option<usize>,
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
        let search_changed = cx.subscribe_in(&search, window, |v, _, event: &InputEvent, w, cx| {
            if matches!(event, InputEvent::Change) {
                v.select_visible(w, cx);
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
            scope: Scope::All,
            collapse_sidebar: false,
            folders_overlay: false,
            reminder_date: cx.new(|cx| InputState::new(window, cx).placeholder("YYYY-MM-DD")),
            reminder_time: cx.new(|cx| InputState::new(window, cx).placeholder("HH:MM")),
            reminder_error: None,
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
            preview: None,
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
        self.reminder = note.as_ref().and_then(|n| n.reminder);
        self.choosing_reminder = false;
        self.attachments.clear();
        self.saved = note.map(|note| note.draft).unwrap_or_default();
        self.markdown_preview = app::perch::tasks::is_checklist(&self.saved.body);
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
                        if matches!(command, Command::SetReminder(..)) {
                            app::note_capsules::refresh_note(*id, cx);
                        }
                        if let Some(note) = self.notes.iter_mut().find(|note| note.id == *id) {
                            note.reminder = due;
                        }
                        if self.id == Some(*id) {
                            self.reminder = due;
                        }
                        if matches!(command, Command::SetReminder(..)) {
                            self.choosing_reminder = false;
                            if self.scope == Scope::Reminders && due.is_none() {
                                self.select_visible(window, cx);
                            }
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
                        if !matches!(command, Command::LoadAttachments(..)) {
                            app::note_capsules::refresh_note(id, cx);
                        }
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
                app::note_cards::sync_title(
                    id,
                    self.saved.title.clone(),
                    self.saved.category.clone(),
                    cx,
                );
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
                    self.folders_overlay = false;
                    self.deleted = *deleted;
                    self.scope = Scope::All;
                    self.category_filter = None;
                }
                if let Command::Category(_, to, _) = command {
                    // A category rename can change several open and folded notes at once.
                    let desktop = app::note_capsules::desktop_ids(cx);
                    for note in self.notes.iter().filter(|n| n.draft.category == *to) {
                        if desktop.contains(&note.id) {
                            app::note_cards::sync_title(
                                note.id,
                                note.draft.title.clone(),
                                to.clone(),
                                cx,
                            );
                        }
                    }
                    app::note_capsules::refresh_all(cx);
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
                    app::note_cards::sync_title(
                        *id,
                        self.saved.title.clone(),
                        self.saved.category.clone(),
                        cx,
                    );
                    app::note_capsules::refresh_note(*id, cx);
                }
                if let Command::Recycle(id, true) = command {
                    app::note_capsules::remove_from_queue(*id, cx);
                    app::note_cards::close(*id, cx);
                }
                if matches!(
                    command,
                    Command::List(..) | Command::Recycle(..) | Command::Category(..)
                ) {
                    self.select_visible(window, cx);
                }
                if self.closing {
                    self.request_close(window, cx);
                }
            }
            Ok(Response::Versions(versions)) => {
                self.preview = (!versions.is_empty()).then_some(0);
                self.versions = Some(versions);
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
                self.search
                    .update(cx, |field, cx| field.set_value("", window, cx));
                self.load(None, window, cx);
                if let Some(category) = self.category_filter.clone() {
                    self.category
                        .update(cx, |state, cx| state.set_value(category, window, cx));
                }
                self.scope = Scope::All;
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

    pub(crate) fn reminder_fired(&mut self, id: i64, due: i64, cx: &mut Context<Self>) {
        if let Some(note) = self
            .notes
            .iter_mut()
            .find(|n| n.id == id && n.reminder == Some(due))
        {
            note.reminder = None;
        }
        if self.id == Some(id) && self.reminder == Some(due) {
            self.reminder = None;
        }
        cx.notify();
    }
}
