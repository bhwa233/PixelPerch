use super::*;

pub(super) fn start_clipboard(
    probe: bool,
    cx: &mut App,
) -> Result<(AnyWindowHandle, WeakEntity<HistoryPanel>), String> {
    let (commands, incoming) = async_channel::unbounded();
    let win_v =
        (!probe && std::env::var_os("PANE_RUST_DATA_DIR").is_none()).then(async_channel::unbounded);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(372.), px(640.)),
            cx,
        ))),
        window_min_size: Some(size(px(320.), px(420.))),
        titlebar: None,
        kind: WindowKind::PopUp,
        is_resizable: true,
        show: false,
        window_background: WindowBackgroundAppearance::Blurred,
        ..Default::default()
    };
    let (window, view) = WindowHost::open(options, Mode::Passive, cx, |window, cx| {
        window.set_window_title(if probe {
            "spark233 Clipboard Preview"
        } else {
            "spark233 Clipboard"
        });
        let panel = cx.new(|cx| {
            HistoryPanel::new(
                window,
                commands.clone(),
                win_v.as_ref().map(|(sender, _)| sender.clone()),
                probe,
                cx,
            )
        });
        if !probe {
            let view = panel.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                if platform::visible(window) {
                    hotkeys::toggle_clipboard_hotkey(window, &view, cx);
                }
                false
            });
        }
        panel
    })?;
    let panel_key_task = if probe {
        None
    } else {
        match window.update(cx, |_, window, cx| {
            WindowHost::listen_panel_keys(window, cx)
        }) {
            Ok(Ok(presses)) => {
                let view = view.downgrade();
                Some(cx.spawn(async move |cx| {
                    while let Ok(press) = presses.recv().await {
                        if window
                            .update(cx, |_, window, cx| {
                                if !platform::visible(window) {
                                    return;
                                }
                                let Some((action, number)) = WindowHost::panel_keys(window, cx)
                                    .and_then(|keys| keys.code(press))
                                else {
                                    return;
                                };
                                if clipboard_target_is_foreground(window, cx) {
                                    let _ = view.update(cx, |view, cx| {
                                        view.handle_routed_key(action, number, window, cx);
                                    });
                                } else if action == 8 {
                                    let _ = view.update(cx, |view, cx| view.flush_draft(cx));
                                    WindowHost::hide(window, cx, false);
                                }
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }))
            }
            Ok(Err(error)) => {
                eprintln!("Could not initialize clipboard keyboard routing: {error}");
                None
            }
            Err(error) => return Err(error.to_string()),
        }
    };
    let clipboard_events = window
        .update(cx, |_, window, _| platform::clipboard::listen(window))
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    let win_v_refresh = win_v.as_ref().map(|(sender, _)| sender.clone());
    let capture = cx.spawn(async move |_| {
        while let Ok(event) = clipboard_events.recv().await {
            match event {
                platform::clipboard::Event::Changed(sequence) => {
                    if commands
                        .send(Command::Capture(sequence, std::time::Instant::now()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                platform::clipboard::Event::TaskbarCreated => {
                    if let Some(sender) = &win_v_refresh {
                        let _ = sender.try_send(win_v::Action::Refresh);
                    }
                }
            }
        }
    });
    let data =
        cx.background_spawn(async { clipboard::History::open(&crate::storage::data_directory()?) });
    let quit_view = view.downgrade();
    let replacement = win_v.map(|(send, receive)| {
        let _ = send.try_send(win_v::Action::Refresh);
        hotkeys::start_win_v(window, quit_view.clone(), receive, cx)
    });
    let storage = cx.spawn(async move |cx| {
        let history = match data.await {
            Ok(history) => std::sync::Arc::new(history),
            Err(error) => {
                let _ = window.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| view.update_entries(Err(error), window, cx));
                });
                return;
            }
        };
        let initial = cx
            .background_spawn({
                let history = history.clone();
                async move { (history.entries(), history.exclusions()) }
            })
            .await;
        let _ = window.update(cx, |_, window, cx| {
            if let Ok(entries) = &initial.0
                && let Some(entry) = entries
                    .iter()
                    .filter(|entry| !entry.archived)
                    .max_by_key(|entry| entry.copied_at)
                && let Some(stamp) = entry.copied_at
                && let Ok(age) = u64::try_from(chrono::Utc::now().timestamp() - stamp)
                && let Some(at) =
                    std::time::Instant::now().checked_sub(std::time::Duration::from_secs(age))
            {
                cx.global_mut::<RecentClipboardSlot>().0 = Some(RecentClipboard {
                    entry: entry.clone(),
                    at,
                });
            }
            view.update(cx, |view, cx| {
                view.update_exclusions(initial.1, cx);
                view.update_entries(initial.0, window, cx);
            });
        });
        while let Ok(command) = incoming.recv().await {
            let history = history.clone();
            if let Command::QuitDraft(draft, reply) = command {
                let result = cx
                    .background_spawn(async move {
                        if let Some((id, draft)) = draft {
                            history.set_draft(id, draft.as_deref())?;
                        }
                        Ok(())
                    })
                    .await;
                let _ = reply.try_send(result);
                continue;
            }
            if let Command::Paste {
                window: origin,
                request,
                id,
                plain_only,
            } = command
            {
                let result = cx
                    .background_spawn(async move {
                        Ok(platform::clipboard::prepare(
                            history.content(id, plain_only)?,
                        )?)
                    })
                    .await;
                let _ = origin.update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| {
                        view.finish_paste(request, result, window, cx)
                    });
                });
                continue;
            }
            if let Command::SetExclusions(programs) = command {
                let result = cx
                    .background_spawn(async move {
                        history.set_exclusions(&programs)?;
                        Ok(programs)
                    })
                    .await;
                if window
                    .update(cx, |_, _, cx| {
                        view.update(cx, |view, cx| view.update_exclusions(result, cx));
                    })
                    .is_err()
                {
                    break;
                }
                continue;
            }
            if let Command::Export(id, path) = command {
                let result = cx
                    .background_spawn(async move { history.export(id, &path) })
                    .await;
                if window
                    .update(cx, |_, _, cx| {
                        view.update(cx, |view, cx| view.finish_export(result, cx));
                    })
                    .is_err()
                {
                    break;
                }
                continue;
            }
            if let Command::ImportGallery(paths, group) = command {
                let import_group = group.clone();
                let result = cx
                    .background_spawn(async move {
                        let report = history.import_gallery(&paths, &import_group)?;
                        history.entries().map(|entries| (report, entries))
                    })
                    .await;
                if window
                    .update(cx, |_, window, cx| {
                        view.update(cx, |view, cx| {
                            view.finish_gallery(result, group, window, cx)
                        });
                    })
                    .is_err()
                {
                    break;
                }
                continue;
            }
            let editing_details = matches!(&command, Command::SetDetails(..));
            let saving_copy = matches!(&command, Command::SaveCopy(..));
            let merging = matches!(&command, Command::Merge(..));
            if matches!(&command, Command::Capture(..)) {
                let enabled = cx.update(|cx| {
                    host_settings(cx).module_enabled(crate::settings::ModuleId::Clipboard)
                });
                if !enabled {
                    continue;
                }
            }
            let result = cx
                .background_spawn(async move {
                    let mut preferred = None;
                    let mut recent_capture = None;
                    match command {
                        Command::Capture(sequence, at) => {
                            if let Some((content, program)) =
                                platform::clipboard::read(sequence, &history.exclusions()?)?
                            {
                                recent_capture = history
                                    .record(
                                        &content,
                                        program.as_deref(),
                                        clipboard::RecordMode::History,
                                    )?
                                    .map(|id| (id, at));
                                let (sync_kind, sync_text, sync_image_hash) = match &content {
                                    clipboard::Content::Text { plain, .. } => {
                                        ("text", Some(plain.clone()), None)
                                    }
                                    clipboard::Content::Files { display, .. } => {
                                        ("files", Some(display.clone()), None)
                                    }
                                    clipboard::Content::Image(png) => {
                                        use sha2::{Digest, Sha256};
                                        use std::fmt::Write as _;
                                        let mut hash = String::new();
                                        for b in Sha256::digest(png) {
                                            let _ = write!(&mut hash, "{b:02x}");
                                        }
                                        ("image", None, Some(hash))
                                    }
                                };
                                if let Ok(dir) = crate::storage::data_directory()
                                    && crate::sync::StoredCredentials::read(&dir)
                                        .ok()
                                        .flatten()
                                        .is_some()
                                    && let Ok(mut store) = crate::sync::SyncStore::open(&dir)
                                {
                                    let entry_id = uuid::Uuid::new_v4().to_string();
                                    let copied_at = chrono::Utc::now().timestamp_millis();
                                    let (object_id, image_path) = match sync_image_hash {
                                        Some(hash) => {
                                            let path = dir
                                                .join("clipboard-images")
                                                .join(format!("{hash}.png"));
                                            (
                                                Some(uuid::Uuid::new_v4().to_string()),
                                                Some(path.to_string_lossy().into_owned()),
                                            )
                                        }
                                        None => (None, None),
                                    };
                                    let payload = serde_json::json!({
                                        "kind": sync_kind,
                                        "text": sync_text,
                                        "source": program,
                                        "copiedAt": copied_at,
                                        "imageObjectId": object_id,
                                    })
                                    .to_string();
                                    let _ = store.enqueue_clipboard(
                                        &entry_id,
                                        copied_at,
                                        false,
                                        Some(&payload),
                                        object_id.as_deref(),
                                        image_path.as_deref(),
                                    );
                                }
                            } else {
                                return Ok(None);
                            }
                        }
                        Command::Pin(id, pinned) => history.pin(id, pinned)?,
                        Command::Favorite(id, favorite) => history.favorite(id, favorite)?,
                        Command::Remove(id) => history.remove(id)?,
                        Command::SetDetails(id, details) => history.set_details(id, &details)?,
                        Command::Draft(id, draft) => history.set_draft(id, draft.as_deref())?,
                        Command::SaveCopy(id, body) => {
                            preferred = Some(history.save_text_copy(id, &body)?)
                        }
                        Command::Merge(ids) => {
                            preferred = crate::clipboard_merge::merge(&history, &ids)?
                        }
                        Command::Paste { .. }
                        | Command::SetExclusions(_)
                        | Command::Export(..)
                        | Command::ImportGallery(..)
                        | Command::QuitDraft(..) => {
                            unreachable!()
                        }
                    }
                    history
                        .entries()
                        .map(|entries| Some((entries, preferred, recent_capture)))
                })
                .await;
            let (result, preferred, recent_capture) = match result {
                Ok(None) => continue,
                Ok(Some((entries, preferred, recent))) => (Ok(entries), preferred, recent),
                Err(error) => (Err(error), None, None),
            };
            if let Some((id, at)) = recent_capture
                && let Ok(entries) = &result
                && let Some(entry) = entries.iter().find(|entry| entry.id == id).cloned()
            {
                cx.update(|cx| {
                    cx.global_mut::<RecentClipboardSlot>().0 = Some(RecentClipboard { entry, at });
                });
            }
            if window
                .update(cx, |_, window, cx| {
                    view.update(cx, |view, cx| {
                        if editing_details {
                            view.finish_details(result.is_ok(), cx);
                        }
                        if saving_copy {
                            view.finish_text_copy(result.is_ok(), cx);
                        }
                        if merging {
                            view.finish_merge(result.is_ok(), cx);
                        }
                        view.set_entries(result, preferred, window, cx);
                    });
                })
                .is_err()
            {
                break;
            }
        }
    });
    let mut tasks = vec![capture, storage];
    tasks.extend(panel_key_task);
    tasks.extend(replacement);
    WindowHost::own(window, None, tasks, cx);
    Ok((window, quit_view))
}
