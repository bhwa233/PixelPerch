use crate::notes::{self, Attachment, Draft, Note, Version};
use std::path::{Path, PathBuf};

pub enum CardNote {
    Saved(i64),
    Draft(
        std::sync::Arc<std::sync::atomic::AtomicI64>,
        crate::screenshots::PinBounds,
    ),
}

pub enum Command {
    FinishQuit,
    List(bool),
    Refresh(bool),
    Save(Option<i64>, Draft, bool),
    Metadata(i64, Draft),
    Recycle(i64, bool),
    History(i64),
    Restore(i64, i64, Draft),
    Import(Vec<PathBuf>),
    Export(PathBuf, String),
    Category(String, String, bool),
    CardBody(
        CardNote,
        Option<String>,
        String,
        bool,
        Option<Vec<u8>>,
        async_channel::Sender<crate::storage::Result<Option<i64>>>,
    ),
    CardLayout(i64, Option<crate::screenshots::PinBounds>),
    CreateNote(Draft, async_channel::Sender<crate::storage::Result<Note>>),
    UnpinCard(i64, async_channel::Sender<crate::storage::Result<()>>),
    ReadReminder(i64),
    SetReminder(i64, Option<i64>),
    LoadAttachments(i64),
    AddAttachment(i64, PathBuf),
    RemoveAttachment(i64, Attachment),
}

pub enum Response {
    Notes(Vec<Note>),
    Saved(i64, Vec<Note>),
    Versions(Vec<Version>),
    Imported(Vec<Note>, Option<i64>, String),
    Exported,
    CardSaved(Option<i64>, Vec<Note>),
    LayoutSaved,
    Reminder(Option<i64>),
    Attachments(i64, Vec<Attachment>),
}

pub(crate) fn execute(directory: &Path, command: &Command) -> crate::storage::Result<Response> {
    std::fs::create_dir_all(directory)?;
    let mut db = notes::open(&directory.join("notes.sqlite3"))?;
    if let Some(credentials) = crate::sync::StoredCredentials::read(directory)? {
        notes::track_sync(&db, &credentials.context_id())?;
    }
    match command {
        Command::FinishQuit => unreachable!(),
        Command::List(deleted) | Command::Refresh(deleted) => {
            Ok(Response::Notes(notes::list(&db, *deleted)?))
        }
        Command::Save(id, draft, checkpoint) => {
            let id = notes::save(&mut db, *id, draft, *checkpoint)?;
            Ok(Response::Saved(id, notes::list(&db, false)?))
        }
        Command::Metadata(id, draft) => {
            notes::save_metadata(&db, *id, draft)?;
            Ok(Response::Saved(*id, notes::list(&db, false)?))
        }
        Command::Recycle(id, deleted) => {
            notes::set_deleted(&db, *id, *deleted)?;
            Ok(Response::Notes(notes::list(&db, !*deleted)?))
        }
        Command::History(id) => Ok(Response::Versions(notes::versions(&db, *id)?)),
        Command::Restore(id, version, expected) => {
            notes::restore(&mut db, *id, *version, expected)?;
            Ok(Response::Notes(notes::list(&db, false)?))
        }
        Command::Import(paths) => {
            let mut first = None;
            let mut imported = 0;
            let mut failures = Vec::new();
            for path in paths {
                match notes::import_txt(&mut db, path) {
                    Ok(id) => {
                        first.get_or_insert(id);
                        imported += 1;
                    }
                    Err(error) => failures.push(format!("{} ({error})", path.display())),
                }
            }
            let mut status = format!("Imported {imported} TXT file(s)");
            if !failures.is_empty() {
                status.push_str(&format!("\nFailed: {}", failures.join(", ")));
            }
            Ok(Response::Imported(notes::list(&db, false)?, first, status))
        }
        Command::Export(path, body) => {
            notes::export_txt(path, body)?;
            Ok(Response::Exported)
        }
        Command::Category(from, to, deleted) => {
            notes::replace_category(&db, from, to)?;
            Ok(Response::Notes(notes::list(&db, *deleted)?))
        }
        Command::CardBody(note, title, body, checkpoint, image, _) => {
            use std::sync::atomic::Ordering;
            let existing = match note {
                CardNote::Saved(id) => *id,
                CardNote::Draft(saved, _) => saved.load(Ordering::Acquire),
            };
            let id = if let CardNote::Draft(saved, bounds) = note
                && existing == 0
            {
                if image.is_none()
                    && body.trim().is_empty()
                    && title.as_ref().is_none_or(|title| title.trim().is_empty())
                {
                    return Ok(Response::CardSaved(None, Vec::new()));
                }
                let id = notes::create_card(
                    &mut db,
                    title.as_deref().unwrap_or(""),
                    body,
                    *bounds,
                    directory,
                    image.as_deref(),
                )?;
                saved.store(id, Ordering::Release);
                id
            } else {
                notes::save_body(
                    &mut db,
                    existing,
                    title.as_deref(),
                    body,
                    *checkpoint,
                    image.as_deref().map(|bytes| (directory, bytes)),
                )?;
                existing
            };
            Ok(Response::CardSaved(Some(id), notes::list(&db, false)?))
        }
        Command::CardLayout(id, bounds) => {
            notes::set_card(&db, *id, *bounds)?;
            Ok(Response::LayoutSaved)
        }
        Command::CreateNote(draft, _) => {
            let id = notes::save(&mut db, None, draft, false)?;
            Ok(Response::Saved(id, notes::list(&db, false)?))
        }
        Command::UnpinCard(id, _) => {
            notes::set_card(&db, *id, None)?;
            Ok(Response::LayoutSaved)
        }
        Command::ReadReminder(id) => Ok(Response::Reminder(notes::reminder(&db, *id)?)),
        Command::SetReminder(id, due) => {
            notes::set_reminder(&db, *id, *due)?;
            Ok(Response::Reminder(*due))
        }
        Command::LoadAttachments(id) => {
            Ok(Response::Attachments(*id, notes::attachments(&db, *id)?))
        }
        Command::AddAttachment(id, source) => {
            notes::add_attachment(directory, &db, *id, source)?;
            Ok(Response::Attachments(*id, notes::attachments(&db, *id)?))
        }
        Command::RemoveAttachment(note_id, attachment) => {
            notes::remove_attachment(&db, *note_id, attachment)?;
            Ok(Response::Attachments(
                *note_id,
                notes::attachments(&db, *note_id)?,
            ))
        }
    }
}

pub(crate) fn active_note(id: i64) -> crate::storage::Result<Note> {
    let db = notes::open(&crate::storage::data_directory()?.join("notes.sqlite3"))?;
    Ok(db.query_row(
        "SELECT id, title, body, category FROM notes WHERE id = ?1 AND deleted = 0",
        [id],
        notes::read_note,
    )?)
}

/// Read once on the notes worker, never while painting a capsule or a thumbnail.
#[derive(Clone, Default)]
pub(crate) struct DesktopNote {
    pub id: i64,
    pub title: String,
    pub body: String,
    pub category: String,
    pub due: Option<i64>,
    pub cover: Option<PathBuf>,
}

pub(crate) fn capsule_titles(
    ids: &[i64],
) -> crate::storage::Result<std::collections::HashMap<i64, DesktopNote>> {
    use rusqlite::OptionalExtension;
    let db = notes::open(&crate::storage::data_directory()?.join("notes.sqlite3"))?;
    let mut query = db.prepare("SELECT n.title,n.body,n.category,r.due
        FROM notes n LEFT JOIN note_reminders r ON n.id=r.note_id
        WHERE n.id=?1 AND n.deleted=0")?;
    let mut items = std::collections::HashMap::new();
    for &id in ids {
        if let Some((mut title, body, category, due)) = query
            .query_row([id], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get(2)?, row.get(3)?))
            })
            .optional()?
        {
            if title.trim().is_empty() {
                title = body
                    .lines()
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or(crate::i18n::tr("未命名便签", "Untitled note"))
                    .to_owned();
            }
            let cover = notes::attachments(&db, id)?.into_iter().next().map(|a| a.path);
            items.insert(id, DesktopNote {id, title, body, category, due, cover});
        }
    }
    Ok(items)
}

pub(crate) fn restore_cards() -> crate::storage::Result<Vec<(Note, crate::screenshots::PinBounds)>>
{
    let db = notes::open(&crate::storage::data_directory()?.join("notes.sqlite3"))?;
    Ok(notes::cards(&db)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, atomic::AtomicI64};

    #[test]
    fn repeated_image_pastes_share_a_single_draft() {
        let dir = tempfile::tempdir().unwrap();
        let saved = Arc::new(AtomicI64::new(0));
        let bounds = crate::screenshots::PinBounds {
            x: 0,
            y: 0,
            width: 300,
            height: 200,
        };
        let save = |image| {
            let (reply, _receipt) = async_channel::bounded(1);
            let command = Command::CardBody(
                CardNote::Draft(saved.clone(), bounds),
                None,
                String::new(),
                true,
                image,
                reply,
            );
            let Response::CardSaved(id, _) = execute(dir.path(), &command).unwrap() else {
                panic!("expected a card save");
            };
            id
        };
        assert_eq!(save(None), None);
        let id = save(Some(vec![1])).unwrap();
        assert_eq!(save(Some(vec![2])), Some(id));
        assert_eq!(save(None), Some(id));
        let db = notes::open(&dir.path().join("notes.sqlite3")).unwrap();
        assert_eq!(notes::cards(&db).unwrap().len(), 1);
        let items = notes::attachments(&db, id).unwrap();
        assert_eq!(items.len(), 2);
        let remove = Command::RemoveAttachment(id, items[0].clone());
        let Response::Attachments(note_id, remaining) = execute(dir.path(), &remove).unwrap()
        else {
            panic!("expected attachment list");
        };
        assert_eq!(note_id, id);
        assert_eq!(remaining.len(), 1);
        assert_eq!(std::fs::read(&remaining[0].path).unwrap(), vec![2]);
    }
}
