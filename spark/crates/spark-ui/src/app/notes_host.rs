use super::*;

pub(super) struct NotesService {
    pub(super) commands: async_channel::Sender<NoteCommand>,
    _worker: Task<()>,
}

impl Global for NotesService {}

pub(super) fn start_notes(
    cx: &mut App,
) -> Result<(AnyWindowHandle, WeakEntity<NotesPanel>), String> {
    let directory = crate::storage::data_directory().map_err(|error| error.to_string())?;
    let (commands, incoming) = if let Some(service) = cx.try_global::<NotesService>() {
        (service.commands.clone(), None)
    } else {
        let (commands, incoming) = async_channel::unbounded();
        (commands, Some(incoming))
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(1070.), px(690.)),
            cx,
        ))),
        window_min_size: Some(size(px(600.), px(360.))),
        titlebar: None,
        kind: WindowKind::Normal,
        is_resizable: true,
        is_minimizable: true,
        show: false,
        window_background: WindowBackgroundAppearance::MicaBackdrop,
        ..Default::default()
    };
    let (window, view) = WindowHost::open_perch(options, Mode::Activate, cx, |window, cx| {
        window.set_window_title(crate::i18n::tr("便签", "Notes"));
        cx.new(|cx| NotesPanel::new(window, commands.clone(), cx))
    })?;
    commands
        .try_send(NoteCommand::List(false))
        .map_err(|error| error.to_string())?;
    let quit_view = view.downgrade();
    let close_view = view.downgrade();
    let card_commands = commands.clone();
    cx.set_global(NotesWindow(window, quit_view.clone()));
    window
        .update(cx, |_, window, cx| {
            window.on_window_should_close(cx, move |window, cx| {
                let _ = close_view.update(cx, |view, cx| view.request_close(window, cx));
                false
            });
        })
        .map_err(|error| error.to_string())?;
    let Some(incoming) = incoming else {
        return Ok((window, quit_view));
    };
    let storage = cx.spawn(async move |cx| {
        let mut restored_cards = false;
        while let Ok(command) = incoming.recv().await {
            if matches!(command, NoteCommand::FinishQuit) {
                cx.update(|cx| {
                    if let Some(error) = cx.global_mut::<Quitting>().note_error.take() {
                        recover_after_failed_quit(cx);
                        platform::startup_error(error, cx).detach();
                    } else if cx.global::<Quitting>().active {
                        flush_launcher_before_quit(cx);
                    }
                });
                continue;
            }
            let target = cx.update(|cx| {
                cx.try_global::<NotesWindow>()
                    .map(|NotesWindow(window, view)| (*window, view.clone()))
            });
            let directory = directory.clone();
            let (command, result) = cx
                .background_spawn(async move {
                    let result = notes::service::execute(&directory, &command);
                    (command, result)
                })
                .await;
            // Reply from the application service even if its manager window has
            // been destroyed. The window only consumes presentation updates.
            if result.is_ok()
                && matches!(
                    command,
                    NoteCommand::SetReminder(..) | NoteCommand::Recycle(..)
                )
            {
                cx.update(note_reminders::reschedule);
            }
            if let NoteCommand::Refresh(false) = &command
                && let Ok(notes::service::Response::Notes(notes)) = &result
            {
                cx.update(|cx| note_cards::refresh_after_sync(notes, cx));
            }
            if let Ok(notes::service::Response::Attachments(id, items)) = &result {
                cx.update(|cx| note_cards::update_attachments(*id, items, cx));
            }
            if let Err(error) = &result {
                cx.update(|cx| {
                    if let NoteCommand::LoadAttachments(id)
                    | NoteCommand::AddAttachment(id, _)
                    | NoteCommand::RemoveAttachment(id, _) = &command
                    {
                        note_cards::attachment_error(*id, error.to_string(), cx);
                    }
                    if cx.global::<Quitting>().active {
                        cx.global_mut::<Quitting>()
                            .note_error
                            .get_or_insert_with(|| error.to_string());
                    }
                });
            }
            match &command {
                NoteCommand::CardBody(_, _, _, _, _, receipt) => {
                    let reply = match &result {
                        Ok(notes::service::Response::CardSaved(id, _)) => Ok(*id),
                        Err(error) => Err(std::io::Error::other(error.to_string()).into()),
                        _ => unreachable!(),
                    };
                    let _ = receipt.try_send(reply);
                }
                NoteCommand::CreateNote(_, receipt) => {
                    let reply = match &result {
                        Ok(notes::service::Response::Saved(id, notes)) => notes
                            .iter()
                            .find(|note| note.id == *id)
                            .cloned()
                            .ok_or_else(|| {
                                std::io::Error::other("The new note was removed").into()
                            }),
                        Err(error) => Err(std::io::Error::other(error.to_string()).into()),
                        _ => unreachable!(),
                    };
                    let _ = receipt.try_send(reply);
                }
                NoteCommand::UnpinCard(_, receipt) => {
                    let reply = result
                        .as_ref()
                        .map(|_| ())
                        .map_err(|error| std::io::Error::other(error.to_string()).into());
                    let _ = receipt.try_send(reply);
                }
                _ => {}
            }
            let error = result.as_ref().err().map(ToString::to_string);
            let delivered = target.is_some_and(|(window, view)| {
                window
                    .update(cx, |_, window, cx| {
                        view.update(cx, |view, cx| view.finished(result, &command, window, cx))
                    })
                    .is_ok_and(|result| result.is_ok())
            });
            if !delivered && let Some(error) = error {
                cx.update(|cx| platform::startup_error(error, cx).detach());
            }
            if !restored_cards {
                restored_cards = true;
                let restored = cx
                    .background_spawn(async { notes::service::restore_cards() })
                    .await;
                cx.update(|cx| match restored {
                    Ok(cards) => {
                        for (note, bounds) in cards {
                            let body = cx
                                .try_global::<NotesWindow>()
                                .and_then(|NotesWindow(_, view)| view.upgrade())
                                .and_then(|view| view.read(cx).editor_for(note.id));
                            if let Err(error) = note_cards::display(
                                note,
                                body,
                                Some(bounds),
                                card_commands.clone(),
                                cx,
                            ) {
                                report_note_error(error, cx);
                            }
                        }
                    }
                    Err(error) => report_note_error(error.to_string(), cx),
                });
            }
        }
    });
    cx.set_global(NotesService {
        commands,
        _worker: storage,
    });
    Ok((window, quit_view))
}
