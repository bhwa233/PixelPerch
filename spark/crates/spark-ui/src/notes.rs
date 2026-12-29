pub(crate) mod service;

use crate::screenshots::PinBounds;
use rusqlite::{Connection, OptionalExtension, params};
use std::io;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct Attachment {
    pub id: i64,
    pub path: PathBuf,
}

#[derive(Clone, Default)]
pub struct Note {
    pub id: i64,
    pub draft: Draft,
    /// List metadata, independent from the autosave draft.
    pub updated: i64,
    pub reminder: Option<i64>,
}

#[derive(Clone, Default, PartialEq, Eq)]
pub struct Draft {
    pub title: String,
    pub body: String,
    pub category: String,
}

pub struct Version {
    pub id: i64,
    pub title: String,
    pub body: String,
    pub saved: String,
}

#[derive(Clone)]
pub struct Reminder {
    pub note: i64,
    pub title: String,
    pub due: i64,
}

pub fn open(path: &Path) -> rusqlite::Result<Connection> {
    let db = Connection::open(path)?;
    db.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS notes (
            id INTEGER PRIMARY KEY,
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            updated INTEGER NOT NULL,
            deleted INTEGER NOT NULL DEFAULT 0,
            category TEXT NOT NULL DEFAULT ''
         );
         CREATE TABLE IF NOT EXISTS note_versions (
            id INTEGER PRIMARY KEY,
            note_id INTEGER NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            saved INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS note_cards (
            note_id INTEGER PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE,
            x INTEGER NOT NULL, y INTEGER NOT NULL, width INTEGER NOT NULL, height INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS note_reminders (
            note_id INTEGER PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE,
            due INTEGER NOT NULL
         );
         CREATE TABLE IF NOT EXISTS note_sync_map (
            note_id INTEGER PRIMARY KEY REFERENCES notes(id) ON DELETE CASCADE,
            sync_id TEXT NOT NULL UNIQUE
         );
         CREATE TABLE IF NOT EXISTS note_attachments (
            id INTEGER PRIMARY KEY,
            note_id INTEGER NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
            path TEXT NOT NULL,
            created_at INTEGER NOT NULL
         );",
    )?;
    if !db.column_exists(None, "notes", "category")? {
        db.execute(
            "ALTER TABLE notes ADD COLUMN category TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    db.execute_batch(
        "CREATE TABLE IF NOT EXISTS note_remote_versions (
            context TEXT NOT NULL,
            sync_id TEXT NOT NULL,
            field TEXT NOT NULL,
            version INTEGER NOT NULL,
            PRIMARY KEY(context,sync_id,field)
        );
        CREATE TABLE IF NOT EXISTS note_sync_pending (
            context TEXT NOT NULL,
            note_id INTEGER NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
            revision TEXT NOT NULL,
            title TEXT NOT NULL,
            body TEXT NOT NULL,
            category TEXT NOT NULL,
            deleted INTEGER NOT NULL,
            PRIMARY KEY(context,note_id)
        );
        CREATE TABLE IF NOT EXISTS note_sync_scoped_map (
            context TEXT NOT NULL,
            note_id INTEGER NOT NULL REFERENCES notes(id) ON DELETE CASCADE,
            sync_id TEXT NOT NULL,
            PRIMARY KEY(context,note_id),
            UNIQUE(context,sync_id)
        );
        CREATE TABLE IF NOT EXISTS note_sync_conflicts (
            context TEXT NOT NULL,
            sync_id TEXT NOT NULL,
            field TEXT NOT NULL,
            version INTEGER NOT NULL,
            local_json TEXT NOT NULL,
            remote_json TEXT,
            PRIMARY KEY(context,sync_id,field,version)
        );",
    )?;
    Ok(db)
}

pub(crate) fn track_sync(db: &Connection, context: &str) -> rusqlite::Result<()> {
    // TEMP triggers belong to this local writer's connection. Remote application
    // uses a separate connection, so it cannot enqueue an echo or switch our context.
    db.execute_batch("CREATE TEMP TABLE current_note_sync_context(context TEXT NOT NULL);")?;
    db.execute(
        "INSERT INTO current_note_sync_context VALUES (?1)",
        [context],
    )?;
    // An edited note follows its original pairing even when another space is
    // active. Before the first transfer only its pending row identifies the owner.
    // If older data links the note to several spaces, only an associated active
    // pairing can identify the destination. Guessing would disclose the edit.
    db.execute_batch(
        "CREATE TEMP TRIGGER queue_note_insert AFTER INSERT ON main.notes BEGIN
            INSERT INTO note_sync_pending(context,note_id,revision,title,body,category,deleted)
            VALUES ((SELECT context FROM current_note_sync_context),NEW.id,lower(hex(randomblob(16))),
                    NEW.title,NEW.body,NEW.category,NEW.deleted)
            ON CONFLICT(context,note_id) DO UPDATE SET revision=excluded.revision,
                title=excluded.title,body=excluded.body,category=excluded.category,deleted=excluded.deleted;
        END;
        CREATE TEMP TRIGGER queue_note_update AFTER UPDATE OF title,body,category,deleted ON main.notes
        WHEN OLD.title<>NEW.title OR OLD.body<>NEW.body OR OLD.category<>NEW.category OR OLD.deleted<>NEW.deleted
        BEGIN
            INSERT INTO note_sync_pending(context,note_id,revision,title,body,category,deleted)
            SELECT CASE
                WHEN count(*)=0 THEN (SELECT context FROM current_note_sync_context)
                WHEN count(*)=1 THEN min(context)
                WHEN max(context=(SELECT context FROM current_note_sync_context)) THEN (SELECT context FROM current_note_sync_context)
                ELSE RAISE(ABORT,'Multiple note owners. Select an associated sync space before editing.')
            END,NEW.id,lower(hex(randomblob(16))),NEW.title,NEW.body,NEW.category,NEW.deleted
            FROM (
                SELECT context FROM note_sync_scoped_map WHERE note_id=NEW.id
                UNION SELECT context FROM note_sync_pending WHERE note_id=NEW.id
            ) AS owners WHERE true
            ON CONFLICT(context,note_id) DO UPDATE SET revision=excluded.revision,
                title=excluded.title,body=excluded.body,category=excluded.category,deleted=excluded.deleted;
        END;",
    )
}

pub fn list(db: &Connection, deleted: bool) -> rusqlite::Result<Vec<Note>> {
    let mut statement = db.prepare(
        "SELECT n.id, n.title, n.body, n.category, n.updated, r.due
         FROM notes n LEFT JOIN note_reminders r ON r.note_id=n.id
         WHERE n.deleted = ?1 ORDER BY n.updated DESC, n.id DESC",
    )?;
    statement.query_map([deleted], |row| {
        let mut note = read_note(row)?;
        note.updated = row.get(4)?;
        note.reminder = row.get(5)?;
        Ok(note)
    })?.collect()
}

fn read_note(row: &rusqlite::Row<'_>) -> rusqlite::Result<Note> {
    Ok(Note {
        id: row.get(0)?,
        draft: Draft {
            title: row.get(1)?,
            body: row.get(2)?,
            category: row.get(3)?,
        },
        ..Default::default()
    })
}

pub fn save(
    db: &mut Connection,
    id: Option<i64>,
    draft: &Draft,
    checkpoint: bool,
) -> rusqlite::Result<i64> {
    let tx = db.transaction()?;
    let Draft {
        title,
        body,
        category,
    } = draft;
    let id = match id {
        Some(id) => {
            let current = tx
                .query_row(
                    "SELECT title, body FROM notes WHERE id = ?1 AND deleted = 0",
                    [id],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
                )
                .optional()?
                .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
            if current.0 != *title || current.1 != *body {
                if checkpoint && current.1 != *body {
                    record_version(&tx, id, &current.0, &current.1)?;
                }
                tx.execute(
                    "UPDATE notes SET title = ?2, body = ?3, updated = unixepoch() WHERE id = ?1",
                    params![id, title, body],
                )?;
            }
            tx.execute(
                "UPDATE notes SET category = ?2 WHERE id = ?1 AND category <> ?2",
                params![id, category],
            )?;
            id
        }
        None => tx.query_row(
            "INSERT INTO notes (title, body, updated, category) VALUES (?1, ?2, unixepoch(), ?3) RETURNING id",
            params![title, body, category],
            |row| row.get(0),
        )?,
    };
    tx.commit()?;
    Ok(id)
}

pub fn versions(db: &Connection, id: i64) -> rusqlite::Result<Vec<Version>> {
    let mut statement = db.prepare(
        "SELECT id, title, body, datetime(saved, 'unixepoch', 'localtime')
           FROM note_versions WHERE note_id = ?1 ORDER BY id DESC",
    )?;
    statement
        .query_map([id], |row| {
            Ok(Version {
                id: row.get(0)?,
                title: row.get(1)?,
                body: row.get(2)?,
                saved: row.get(3)?,
            })
        })?
        .collect()
}

pub fn save_body(
    db: &mut Connection,
    id: i64,
    new_title: Option<&str>,
    body: &str,
    checkpoint: bool,
    image: Option<(&Path, &[u8])>,
) -> crate::storage::Result<()> {
    let tx = db.transaction()?;
    let (title, previous): (String, String) = tx.query_row(
        "SELECT title,body FROM notes WHERE id=?1 AND deleted=0",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if previous != body || new_title.is_some_and(|t| t != title) {
        if checkpoint {
            record_version(&tx, id, &title, &previous)?;
        }
        tx.execute(
            "UPDATE notes SET body=?1,title=coalesce(?3,title),updated=unixepoch() WHERE id=?2",
            params![body, id, new_title],
        )?;
    }
    let attachment = image
        .map(|(directory, bytes)| add_attachment_bytes(directory, &tx, id, "png", bytes))
        .transpose()?;
    if let Err(error) = tx.commit() {
        if let Some(attachment) = attachment {
            std::fs::remove_file(attachment.path)?;
        }
        return Err(error.into());
    }
    Ok(())
}

pub(crate) fn create_card(
    db: &mut Connection,
    title: &str,
    body: &str,
    bounds: PinBounds,
    directory: &Path,
    image: Option<&[u8]>,
) -> crate::storage::Result<i64> {
    let tx = db.transaction()?;
    let id = tx.query_row(
        "INSERT INTO notes (title, body, updated) VALUES (?2, ?1, unixepoch()) RETURNING id",
        [body, title],
        |row| row.get(0),
    )?;
    set_card(&tx, id, Some(bounds))?;
    let attachment = image
        .map(|bytes| add_attachment_bytes(directory, &tx, id, "png", bytes))
        .transpose()?;
    if let Err(error) = tx.commit() {
        if let Some(attachment) = attachment {
            std::fs::remove_file(attachment.path)?;
        }
        return Err(error.into());
    }
    Ok(id)
}

pub fn save_metadata(db: &Connection, id: i64, draft: &Draft) -> rusqlite::Result<()> {
    if db.execute(
        "UPDATE notes SET updated=CASE WHEN title<>?2 THEN unixepoch() ELSE updated END,
         title=?2,category=?3 WHERE id=?1 AND deleted=0",
        params![id, draft.title, draft.category],
    )? == 0
    {
        return Err(rusqlite::Error::QueryReturnedNoRows);
    }
    Ok(())
}

pub fn cards(db: &Connection) -> rusqlite::Result<Vec<(Note, PinBounds)>> {
    db.prepare(
        "SELECT n.id,n.title,n.body,n.category,c.x,c.y,c.width,c.height
        FROM note_cards c JOIN notes n ON c.note_id=n.id WHERE n.deleted=0 ORDER BY n.id",
    )?
    .query_map([], |row| {
        Ok((
            read_note(row)?,
            PinBounds {
                x: row.get(4)?,
                y: row.get(5)?,
                width: row.get(6)?,
                height: row.get(7)?,
            },
        ))
    })?
    .collect()
}

pub fn set_card(db: &Connection, id: i64, bounds: Option<PinBounds>) -> rusqlite::Result<()> {
    if let Some(bounds) = bounds {
        db.execute("INSERT INTO note_cards(note_id,x,y,width,height)
            SELECT id,?2,?3,?4,?5 FROM notes WHERE id=?1 AND deleted=0
            ON CONFLICT(note_id) DO UPDATE SET x=excluded.x,y=excluded.y,width=excluded.width,height=excluded.height",
            params![id,bounds.x,bounds.y,bounds.width,bounds.height])?;
    } else {
        db.execute("DELETE FROM note_cards WHERE note_id=?1", [id])?;
    }
    Ok(())
}

#[cfg(test)]
mod card_tests {
    use super::*;

    #[test]
    fn desktop_edits_and_manager_metadata_survive_reopening() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("notes.sqlite3");
        let mut connection = open(&path).unwrap();
        let original = Draft {
            title: "Draft".into(),
            body: "First".into(),
            category: "Home".into(),
        };
        let note = save(&mut connection, None, &original, false).unwrap();
        set_card(
            &connection,
            note,
            Some(PinBounds {
                x: -240,
                y: 28,
                width: 300,
                height: 180,
            }),
        )
        .unwrap();
        save_body(&mut connection, note, None, "Second", true, None).unwrap();
        let metadata = Draft {
            title: "Updated title".into(),
            category: "Work".into(),
            ..original
        };
        save_metadata(&connection, note, &metadata).unwrap();
        drop(connection);
        let connection = open(&path).unwrap();
        let pinned = cards(&connection).unwrap();
        assert_eq!(pinned.len(), 1);
        assert_eq!(pinned[0].0.draft.body, "Second");
        assert_eq!(pinned[0].0.draft.title, "Updated title");
        assert_eq!(pinned[0].0.draft.category, "Work");
        assert_eq!(pinned[0].1.x, -240);
        assert_eq!(versions(&connection, note).unwrap()[0].body, "First");
        set_card(&connection, note, None).unwrap();
        assert!(cards(&connection).unwrap().is_empty());
        assert_eq!(list(&connection, false).unwrap()[0].draft.body, "Second");
        set_deleted(&connection, note, true).unwrap();
        set_card(&connection, note, Some(pinned[0].1)).unwrap();
        set_deleted(&connection, note, false).unwrap();
        assert!(cards(&connection).unwrap().is_empty());
    }
}

pub fn restore(
    db: &mut Connection,
    id: i64,
    version: i64,
    expected: &Draft,
) -> crate::storage::Result<()> {
    let tx = db.transaction()?;
    let current = tx.query_row(
        "SELECT title, body FROM notes WHERE id = ?1 AND deleted = 0",
        [id],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    )?;
    if current.0 != expected.title || current.1 != expected.body {
        return Err(std::io::Error::other(
            "The note changed. Reopen its history before restoring.",
        )
        .into());
    }
    let (title, body): (String, String) = tx.query_row(
        "SELECT title, body FROM note_versions WHERE id = ?1 AND note_id = ?2",
        params![version, id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if current != (title.clone(), body.clone()) {
        record_version(&tx, id, &current.0, &current.1)?;
        tx.execute(
            "UPDATE notes SET title = ?2, body = ?3, updated = unixepoch() WHERE id = ?1",
            params![id, title, body],
        )?;
    }
    tx.commit()?;
    Ok(())
}

fn record_version(db: &Connection, id: i64, title: &str, body: &str) -> rusqlite::Result<()> {
    db.execute(
        "INSERT INTO note_versions (note_id, title, body, saved) VALUES (?1, ?2, ?3, unixepoch())",
        params![id, title, body],
    )?;
    // Match the 30 versions per note retained by the existing Pane notes design.
    db.execute(
        "DELETE FROM note_versions WHERE note_id = ?1 AND id IN
            (SELECT id FROM note_versions WHERE note_id = ?1 ORDER BY id DESC LIMIT -1 OFFSET 30)",
        [id],
    )?;
    Ok(())
}

pub fn set_deleted(db: &Connection, id: i64, deleted: bool) -> rusqlite::Result<()> {
    let tx = db.unchecked_transaction()?;
    tx.execute(
        "UPDATE notes SET deleted = ?2, updated = unixepoch() WHERE id = ?1",
        params![id, deleted],
    )?;
    if deleted {
        tx.execute("DELETE FROM note_reminders WHERE note_id=?1", [id])?;
        tx.execute("DELETE FROM note_cards WHERE note_id=?1", [id])?;
    }
    tx.commit()
}

pub fn reminder(db: &Connection, note: i64) -> rusqlite::Result<Option<i64>> {
    db.query_row(
        "SELECT due FROM note_reminders WHERE note_id=?1",
        [note],
        |row| row.get(0),
    )
    .optional()
}

pub fn set_reminder(db: &Connection, note: i64, due: Option<i64>) -> rusqlite::Result<()> {
    if let Some(due) = due {
        if db.execute(
            "INSERT INTO note_reminders(note_id,due)
            SELECT id,?2 FROM notes WHERE id=?1 AND deleted=0
            ON CONFLICT(note_id) DO UPDATE SET due=excluded.due",
            params![note, due],
        )? == 0
        {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
    } else {
        db.execute("DELETE FROM note_reminders WHERE note_id=?1", [note])?;
    }
    Ok(())
}

pub fn reminder_schedule(
    db: &Connection,
    now: i64,
) -> rusqlite::Result<(Vec<Reminder>, Option<i64>)> {
    let mut query = db.prepare(
        "SELECT n.id,n.title,r.due FROM note_reminders r JOIN notes n ON n.id=r.note_id
        WHERE n.deleted=0 ORDER BY r.due,n.id",
    )?;
    let mut rows = query.query([])?;
    let mut ready = Vec::new();
    while let Some(row) = rows.next()? {
        let due = row.get(2)?;
        if due > now {
            return Ok((ready, Some(due)));
        }
        ready.push(Reminder {
            note: row.get(0)?,
            title: row.get(1)?,
            due,
        });
    }
    Ok((ready, None))
}

pub fn acknowledge_reminder(db: &Connection, note: i64, due: i64) -> rusqlite::Result<()> {
    db.execute(
        "DELETE FROM note_reminders WHERE note_id=?1 AND due=?2",
        params![note, due],
    )?;
    Ok(())
}

#[cfg(test)]
mod reminder_tests {
    use super::*;

    #[test]
    fn note_index_includes_due_times_without_filtering_out_normal_notes() {
        let directory = tempfile::tempdir().unwrap();
        let mut db = open(&directory.path().join("notes.sqlite3")).unwrap();
        let regular=save(&mut db, None, &Draft {title:"plain".into(), ..Default::default()}, false).unwrap();
        let scheduled=save(&mut db, None, &Draft {title:"due".into(), ..Default::default()}, false).unwrap();
        set_reminder(&db, scheduled, Some(1_900_000_000)).unwrap();
        let rows=list(&db,false).unwrap();
        assert_eq!(rows.len(),2);
        assert!(rows.iter().all(|r|r.updated>0));
        assert_eq!(rows.iter().find(|r|r.id==regular).unwrap().reminder,None);
        assert_eq!(rows.iter().find(|r|r.id==scheduled).unwrap().reminder,Some(1_900_000_000));
    }

    #[test]
    fn stale_acknowledgement_cannot_clear_a_rescheduled_reminder() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("notes.sqlite3");
        let mut db = open(&path).unwrap();
        let id = save(
            &mut db,
            None,
            &Draft {
                title: "Reminder".into(),
                ..Draft::default()
            },
            false,
        )
        .unwrap();
        set_reminder(&db, id, Some(100)).unwrap();
        drop(db);
        let db = open(&path).unwrap();
        assert_eq!(reminder_schedule(&db, 100).unwrap().0[0].due, 100);
        set_reminder(&db, id, Some(200)).unwrap();
        acknowledge_reminder(&db, id, 100).unwrap();
        assert_eq!(reminder(&db, id).unwrap(), Some(200));
        assert!(versions(&db, id).unwrap().is_empty());
        set_deleted(&db, id, true).unwrap();
        set_deleted(&db, id, false).unwrap();
        assert!(reminder_schedule(&db, 200).unwrap().0.is_empty());
        assert!(reminder(&db, id).unwrap().is_none());
    }

    #[test]
    fn later_reminders_arrive_while_the_first_is_unacknowledged() {
        let mut db = open(Path::new(":memory:")).unwrap();
        let first = save(&mut db, None, &Draft::default(), false).unwrap();
        let second = save(&mut db, None, &Draft::default(), false).unwrap();
        set_reminder(&db, first, Some(100)).unwrap();
        set_reminder(&db, second, Some(200)).unwrap();
        let (ready, next) = reminder_schedule(&db, 100).unwrap();
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].note, first);
        assert_eq!(next, Some(200));
        let (ready, next) = reminder_schedule(&db, 200).unwrap();
        assert_eq!(
            ready.iter().map(|r| r.note).collect::<Vec<_>>(),
            [first, second]
        );
        assert_eq!(next, None);
        acknowledge_reminder(&db, second, 200).unwrap();
        assert_eq!(reminder_schedule(&db, 201).unwrap().0[0].note, first);
    }
}

pub fn replace_category(db: &Connection, from: &str, to: &str) -> rusqlite::Result<()> {
    db.execute(
        "UPDATE notes SET category = ?2 WHERE category = ?1",
        params![from, to],
    )?;
    Ok(())
}

pub fn import_txt(db: &mut Connection, path: &Path) -> crate::storage::Result<i64> {
    if !is_txt(path) {
        return Err(io::Error::other("Select a .txt file").into());
    }
    let body = std::fs::read_to_string(path)?;
    let body = body.strip_prefix('\u{feff}').unwrap_or(&body);
    if body.contains('\0') {
        return Err(io::Error::other("The file contains NUL bytes").into());
    }
    let body = body.replace("\r\n", "\n").replace('\r', "\n");
    let title = path
        .file_stem()
        .ok_or_else(|| io::Error::other("The file has no name"))?
        .to_string_lossy();
    Ok(save(
        db,
        None,
        &Draft {
            title: title.into_owned(),
            body,
            category: String::new(),
        },
        false,
    )?)
}

pub fn export_txt(path: &Path, body: &str) -> crate::storage::Result<()> {
    if !is_txt(path) {
        return Err(io::Error::other("Use a .txt file name").into());
    }
    crate::storage::write_atomic(path, body.as_bytes())?;
    Ok(())
}

fn is_txt(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("txt"))
}

pub fn suggested_file_name(title: &str, body: &str) -> String {
    let stem = if title.trim().is_empty() {
        body.lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or("")
    } else {
        title.trim()
    };
    // Follow Pane's existing 80 UTF-16 unit limit for suggested names so the
    // dialog can use the suggestion without carrying a whole paragraph.
    let mut name = String::new();
    let mut units = 0;
    for character in stem
        .chars()
        .filter(|c| !c.is_control() && !r#"<>:"/\|?*"#.contains(*c))
    {
        units += character.len_utf16();
        if units > 80 {
            break;
        }
        name.push(character);
    }
    let name = name.trim_matches([' ', '.']);
    if name.is_empty() {
        return "Untitled.txt".to_owned();
    }
    let base = name
        .split('.')
        .next()
        .unwrap_or(name)
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(
        base.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || ["COM", "LPT"].iter().any(|prefix| {
        base.strip_prefix(prefix).is_some_and(|suffix| {
            matches!(
                suffix,
                "1" | "2"
                    | "3"
                    | "4"
                    | "5"
                    | "6"
                    | "7"
                    | "8"
                    | "9"
                    | "\u{b9}"
                    | "\u{b2}"
                    | "\u{b3}"
            )
        })
    });
    format!("{}{name}.txt", if reserved { "_" } else { "" })
}

pub fn ensure_sync_id(db: &Connection, note_id: i64, context: &str) -> rusqlite::Result<String> {
    if let Some(existing) = db
        .query_row(
            "SELECT sync_id FROM note_sync_scoped_map WHERE note_id = ?1 AND context=?2",
            params![note_id, context],
            |row| row.get::<_, String>(0),
        )
        .optional()?
    {
        return Ok(existing);
    }
    let sync_id = uuid::Uuid::new_v4().to_string();
    db.execute(
        "INSERT OR IGNORE INTO note_sync_scoped_map (note_id, sync_id,context) VALUES (?1, ?2,?3)",
        params![note_id, sync_id, context],
    )?;
    db.query_row(
        "SELECT sync_id FROM note_sync_scoped_map WHERE note_id = ?1 AND context=?2",
        params![note_id, context],
        |row| row.get(0),
    )
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct NoteConflict {
    pub context: String,
    pub sync_id: String,
    pub version: i64,
    pub local: Draft,
    pub local_recycled: bool,
    pub remote: Option<Draft>,
    pub remote_recycled: bool,
    note_id: i64,
}

#[derive(Clone, Copy)]
pub(crate) enum ConflictChoice {
    Local,
    Remote,
    Both,
}

pub(crate) fn conflicts(
    db: &Connection,
    context: &str,
) -> crate::storage::Result<Vec<NoteConflict>> {
    let mut query = db.prepare(
        "SELECT n.id,n.title,n.body,n.category,n.deleted,c.sync_id,c.version,c.field,c.remote_json
         FROM note_sync_conflicts c
         JOIN note_sync_scoped_map m ON m.context=c.context AND m.sync_id=c.sync_id
         JOIN notes n ON n.id=m.note_id WHERE c.context=?1 ORDER BY c.sync_id,c.version",
    )?;
    let mut rows = query.query([context])?;
    let mut result = Vec::<NoteConflict>::new();
    while let Some(row) = rows.next()? {
        let sync_id: String = row.get(5)?;
        if result.last().is_none_or(|item| item.sync_id != sync_id) {
            let note = read_note(row)?;
            result.push(NoteConflict {
                context: context.to_owned(),
                sync_id,
                note_id: note.id,
                version: row.get(6)?,
                local: note.draft.clone(),
                local_recycled: row.get(4)?,
                remote: Some(note.draft),
                remote_recycled: row.get(4)?,
            });
        }
        let item = result.last_mut().expect("current conflict group");
        item.version = row.get(6)?;
        let field: String = row.get(7)?;
        let raw: Option<String> = row.get(8)?;
        let Some(raw) = raw else {
            item.remote = None;
            continue;
        };
        let value: serde_json::Value = serde_json::from_str(&raw)?;
        match field.as_str() {
            "content" => {
                item.remote = Some(Draft {
                    title: value["title"].as_str().unwrap_or("Synced Note").into(),
                    body: value["body"].as_str().unwrap_or("").into(),
                    category: value["category"].as_str().unwrap_or("").into(),
                });
            }
            "category" => {
                if let Some(draft) = &mut item.remote {
                    draft.category = value["category"]
                        .as_str()
                        .or_else(|| value.as_str())
                        .ok_or_else(|| io::Error::other("Invalid note category"))?
                        .into();
                }
            }
            "recycled" => {
                item.remote_recycled = value["recycled"]
                    .as_bool()
                    .or_else(|| value.as_bool())
                    .ok_or_else(|| io::Error::other("Invalid recycle state"))?
            }
            _ => return Err(io::Error::other(format!("Unsupported note field: {field}")).into()),
        }
    }
    Ok(result)
}

pub(crate) fn resolve_conflict(
    db: &mut Connection,
    item: &NoteConflict,
    choice: ConflictChoice,
) -> crate::storage::Result<()> {
    use ConflictChoice::*;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if !conflicts(&tx, &item.context)?.contains(item) {
        return Err(io::Error::other(crate::i18n::tr(
            "便签已变化，请刷新冲突列表",
            "Note changed. Refresh conflicts.",
        ))
        .into());
    }
    let id = item.note_id;
    let context = &item.context;
    if matches!(choice, Both) {
        let draft = &item.local;
        let copy: i64 = tx.query_row(
            "INSERT INTO notes(title,body,category,updated) VALUES(?1,?2,?3,unixepoch()) RETURNING id",
            params![draft.title,draft.body,draft.category], |row| row.get(0))?;
        tx.execute(
            "INSERT INTO note_sync_pending SELECT ?1,id,lower(hex(randomblob(16))),title,body,category,deleted
             FROM notes WHERE id=?2", params![context,copy])?;
    }
    tx.execute(
        "DELETE FROM note_sync_pending WHERE context=?1 AND note_id=?2",
        params![context, id],
    )?;
    if item.remote.is_none() {
        // A deleted remote identity cannot accept an ordinary update. A retained
        // local note receives a fresh identity when its journal is transferred.
        tx.execute(
            "DELETE FROM note_sync_scoped_map WHERE context=?1 AND note_id=?2",
            params![context, id],
        )?;
    }
    match choice {
        Local => {
            tx.execute(
                "INSERT INTO note_sync_pending SELECT ?1,id,lower(hex(randomblob(16))),title,body,category,deleted
                 FROM notes WHERE id=?2", params![context,id])?;
        }
        Remote | Both => {
            if let Some(draft) = &item.remote {
                record_version(&tx, id, &item.local.title, &item.local.body)?;
                tx.execute("UPDATE notes SET title=?2,body=?3,category=?4,deleted=?5,updated=unixepoch() WHERE id=?1",
                params![id,draft.title,draft.body,draft.category,item.remote_recycled])?;
            } else {
                tx.execute(
                    "UPDATE notes SET deleted=1,updated=unixepoch() WHERE id=?1",
                    [id],
                )?;
            }
        }
    }
    tx.execute(
        "DELETE FROM note_sync_conflicts WHERE context=?1 AND sync_id=?2",
        params![context, item.sync_id],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn apply_sync_record(
    db: &mut Connection,
    sync_id: &str,
    field: &str,
    payload_json: Option<&str>,
    context: &str,
    version: i64,
    upload_pending: bool,
) -> crate::storage::Result<bool> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let applied: Option<i64> = tx
        .query_row(
            "SELECT version FROM note_remote_versions WHERE context=?1 AND sync_id=?2 AND field=?3",
            params![context, sync_id, field],
            |row| row.get(0),
        )
        .optional()?;
    if applied.is_some_and(|applied| applied >= version) {
        return Ok(false);
    }
    let existing_id: Option<i64> = tx
        .query_row(
            "SELECT note_id FROM note_sync_scoped_map WHERE sync_id = ?1 AND context=?2",
            params![sync_id, context],
            |row| row.get(0),
        )
        .optional()?;
    let mut conflicted = false;
    if let Some(id) = existing_id {
        let local_pending: bool = tx.query_row(
            "SELECT EXISTS(SELECT 1 FROM note_sync_pending WHERE context=?1 AND note_id=?2
              UNION ALL SELECT 1 FROM note_sync_conflicts WHERE context=?1 AND sync_id=?3)",
            params![context, id, sync_id],
            |row| row.get(0),
        )?;
        if upload_pending || local_pending {
            let local: String = tx.query_row(
                "SELECT json_object('title',title,'body',body,'category',category,'deleted',deleted) FROM notes WHERE id=?1",
                [id], |row| row.get(0),
            )?;
            tx.execute(
                "INSERT INTO note_sync_conflicts(context,sync_id,field,version,local_json,remote_json)
                 VALUES (?1,?2,?3,?4,?5,?6)",
                params![context,sync_id,field,version,local,payload_json],
            )?;
            conflicted = true;
        }
    }
    if !conflicted {
        match field {
            "content" => match payload_json {
                None => {
                    if let Some(id) = existing_id {
                        // Deleting the shared row would cascade into other spaces'
                        // mappings, attachments and pending edits.
                        tx.execute(
                            "DELETE FROM note_sync_scoped_map WHERE context=?1 AND note_id=?2",
                            params![context, id],
                        )?;
                        tx.execute(
                            "DELETE FROM notes WHERE id=?1
                            AND NOT EXISTS(SELECT 1 FROM note_sync_scoped_map WHERE note_id=?1)
                            AND NOT EXISTS(SELECT 1 FROM note_sync_pending WHERE note_id=?1)",
                            [id],
                        )?;
                    }
                }
                Some(raw) => {
                    let val: serde_json::Value = serde_json::from_str(raw)?;
                    let title = val["title"].as_str().unwrap_or("Synced Note");
                    let body = val["body"].as_str().unwrap_or("");
                    let category = val["category"].as_str().unwrap_or("");
                    if let Some(id) = existing_id {
                        tx.execute(
                            "UPDATE notes SET title = ?2, body = ?3, category = ?4,
                         updated = unixepoch(), deleted = 0 WHERE id = ?1",
                            params![id, title, body, category],
                        )?;
                    } else {
                        let id: i64 = tx.query_row(
                        "INSERT INTO notes (title, body, updated, category) VALUES (?1, ?2, unixepoch(), ?3) RETURNING id",
                        params![title, body, category],
                        |row| row.get(0),
                    )?;
                        tx.execute(
                        "INSERT INTO note_sync_scoped_map (note_id, sync_id,context) VALUES (?1, ?2,?3)",
                        params![id, sync_id, context],
                    )?;
                    }
                }
            },
            "category" => {
                if let (Some(id), Some(raw)) = (existing_id, payload_json) {
                    let val: serde_json::Value = serde_json::from_str(raw)?;
                    if let Some(cat) = val["category"].as_str().or_else(|| val.as_str()) {
                        tx.execute(
                            "UPDATE notes SET category = ?2 WHERE id = ?1",
                            params![id, cat],
                        )?;
                    }
                }
            }
            "recycled" => {
                if let (Some(id), Some(raw)) = (existing_id, payload_json) {
                    let val: serde_json::Value = serde_json::from_str(raw)?;
                    let recycled = val["recycled"]
                        .as_bool()
                        .or_else(|| val.as_bool())
                        .unwrap_or(false);
                    tx.execute(
                        "UPDATE notes SET deleted = ?2 WHERE id = ?1",
                        params![id, i32::from(recycled)],
                    )?;
                }
            }
            _ => {}
        }
    }
    tx.execute(
        "INSERT INTO note_remote_versions(context,sync_id,field,version) VALUES (?1,?2,?3,?4)
         ON CONFLICT(context,sync_id,field) DO UPDATE SET version=excluded.version",
        params![context, sync_id, field, version],
    )?;
    tx.commit()?;
    Ok(conflicted)
}

pub fn add_attachment(
    data_dir: &Path,
    db: &Connection,
    note_id: i64,
    source: &Path,
) -> crate::storage::Result<Attachment> {
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .filter(|e| e.chars().all(|c| c.is_ascii_alphanumeric()))
        .unwrap_or("png");
    let bytes = std::fs::read(source)?;
    add_attachment_bytes(data_dir, db, note_id, ext, &bytes)
}

pub fn add_attachment_bytes(
    data_dir: &Path,
    db: &Connection,
    note_id: i64,
    ext: &str,
    bytes: &[u8],
) -> crate::storage::Result<Attachment> {
    let dir = data_dir.join("note-attachments");
    std::fs::create_dir_all(&dir)?;
    let target = dir.join(format!("{}.{ext}", uuid::Uuid::new_v4()));
    crate::storage::write_atomic(&target, bytes)?;
    let stored = target
        .file_name()
        .expect("generated attachment filename")
        .to_string_lossy()
        .into_owned();
    let id: i64 = match db.query_row(
        "INSERT INTO note_attachments (note_id, path, created_at)
         SELECT id, ?2, unixepoch() FROM notes WHERE id=?1 AND deleted=0 RETURNING id",
        params![note_id, stored],
        |row| row.get(0),
    ) {
        Ok(id) => id,
        Err(error) => {
            std::fs::remove_file(&target)?;
            return Err(error.into());
        }
    };
    Ok(Attachment { id, path: target })
}

pub fn is_image_attachment(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| {
        matches!(
            e.to_ascii_lowercase().as_str(),
            "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp"
        )
    })
}

pub fn attachments(db: &Connection, note_id: i64) -> rusqlite::Result<Vec<Attachment>> {
    let directory = Path::new(db.path().expect("notes are stored in a file"))
        .parent()
        .expect("notes database directory");
    let mut stmt =
        db.prepare("SELECT id, path FROM note_attachments WHERE note_id = ?1 ORDER BY id ASC")?;
    stmt.query_map([note_id], |row| {
        let stored = PathBuf::from(row.get::<_, String>(1)?);
        let name = stored
            .file_name()
            .ok_or_else(|| rusqlite::Error::InvalidPath(stored.clone()))?;
        Ok(Attachment {
            id: row.get(0)?,
            // Older databases contain an absolute path. Attachments belong to this
            // database's data directory, including after restoring on another PC.
            path: directory.join("note-attachments").join(name),
        })
    })?
    .collect()
}

pub fn remove_attachment(
    db: &Connection,
    note_id: i64,
    attachment: &Attachment,
) -> crate::storage::Result<()> {
    let tx = db.unchecked_transaction()?;
    // SQLite can reuse a deleted row ID. The immutable filename distinguishes
    // a stale click from a later paste, including after a directory restore.
    let current = attachments(&tx, note_id)?
        .into_iter()
        .find(|item| item.id == attachment.id && item.path == attachment.path);
    let Some(current) = current else {
        return Ok(());
    };
    // Reserve delete access before committing the database change. Windows
    // rejects this while another process holds a non-delete-sharing handle.
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::DELETE;
    let _access = match std::fs::OpenOptions::new()
        .access_mode(DELETE)
        .open(&current.path)
    {
        Ok(file) => Some(file),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => {
            return Err(io::Error::other(format!("{}: {error}", current.path.display())).into());
        }
    };
    tx.execute(
        "DELETE FROM note_attachments WHERE note_id=?1 AND id=?2",
        params![note_id, current.id],
    )?;
    tx.commit()?;
    match std::fs::remove_file(&current.path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(io::Error::other(format!("{}: {error}", current.path.display())).into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod attachment_sync_tests {
    use super::*;

    #[test]
    fn locked_attachment_stays_linked_until_delete_access_is_available() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir.path().join("notes.sqlite3")).unwrap();
        let id = save(&mut db, None, &Draft::default(), false).unwrap();
        let image = add_attachment_bytes(dir.path(), &db, id, "png", b"fixture").unwrap();
        let locked = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&image.path)
            .unwrap();
        assert!(remove_attachment(&db, id, &image).is_err());
        assert_eq!(attachments(&db, id).unwrap()[0].path, image.path);
        assert!(image.path.exists());
        drop(locked);
        remove_attachment(&db, id, &image).unwrap();
        assert!(attachments(&db, id).unwrap().is_empty());
        assert!(!image.path.exists());
    }

    #[test]
    fn failed_attachment_insert_rolls_back_existing_card_and_removes_the_image() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir.path().join("notes.sqlite3")).unwrap();
        let id = save(
            &mut db,
            None,
            &Draft {
                body: "old".into(),
                ..Draft::default()
            },
            false,
        )
        .unwrap();
        track_sync(&db, "space").unwrap();
        db.execute_batch(
            "CREATE TEMP TRIGGER fixture_reject BEFORE INSERT ON note_attachments
            BEGIN SELECT RAISE(ABORT,'fixture attachment failure'); END;",
        )
        .unwrap();
        let error =
            save_body(&mut db, id, None, "new", true, Some((dir.path(), b"image"))).unwrap_err();
        assert!(error.to_string().contains("fixture attachment failure"));
        assert_eq!(list(&db, false).unwrap()[0].draft.body, "old");
        assert!(versions(&db, id).unwrap().is_empty());
        assert_eq!(
            db.query_row("SELECT count(*) FROM note_sync_pending", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        assert_eq!(
            std::fs::read_dir(dir.path().join("note-attachments"))
                .unwrap()
                .count(),
            0
        );
        db.execute_batch("DROP TRIGGER fixture_reject").unwrap();
        save_body(&mut db, id, None, "new", true, Some((dir.path(), b"image"))).unwrap();
        assert_eq!(attachments(&db, id).unwrap().len(), 1);
        assert_eq!(list(&db, false).unwrap()[0].draft.body, "new");
    }

    #[test]
    fn image_only_card_commits_with_its_attachment_or_rolls_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir.path().join("notes.sqlite3")).unwrap();
        track_sync(&db, "test").unwrap();
        let bounds = PinBounds {
            x: 10,
            y: 20,
            width: 300,
            height: 200,
        };
        let invalid = dir.path().join("notes.sqlite3");
        assert!(create_card(&mut db, "", "", bounds, &invalid, Some(b"image")).is_err());
        assert!(list(&db, false).unwrap().is_empty());
        assert!(cards(&db).unwrap().is_empty());
        assert_eq!(
            db.query_row("SELECT count(*) FROM note_sync_pending", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        let id = create_card(&mut db, "", "", bounds, dir.path(), Some(b"image")).unwrap();
        assert_eq!(cards(&db).unwrap()[0].0.id, id);
        let items = attachments(&db, id).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(
            db.query_row("SELECT count(*) FROM note_sync_pending", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            1
        );
        assert_eq!(std::fs::read(&items[0].path).unwrap(), b"image");
    }

    #[test]
    fn attachments_and_sync_mapping_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let mut db = open(&dir.path().join("notes.sqlite3")).unwrap();
        let note_id = save(
            &mut db,
            None,
            &Draft {
                title: "Spec".to_owned(),
                body: "# Heading\n- item".to_owned(),
                category: "Work".to_owned(),
            },
            true,
        )
        .unwrap();

        let src_img = dir.path().join("sample.png");
        std::fs::write(&src_img, b"\x89PNG\r\n\x1a\nfixture").unwrap();
        let att = add_attachment(dir.path(), &db, note_id, &src_img).unwrap();
        assert!(att.path.exists());
        assert_eq!(attachments(&db, note_id).unwrap().len(), 1);
        remove_attachment(&db, note_id, &att).unwrap();
        assert!(attachments(&db, note_id).unwrap().is_empty());
        assert!(!att.path.exists());
        let replacement = add_attachment(dir.path(), &db, note_id, &src_img).unwrap();
        assert_eq!(replacement.id, att.id);
        remove_attachment(&db, note_id, &att).unwrap();
        assert_eq!(attachments(&db, note_id).unwrap()[0].path, replacement.path);
        assert!(replacement.path.exists());

        let sync_id = ensure_sync_id(&db, note_id, "test").unwrap();
        assert_eq!(sync_id, ensure_sync_id(&db, note_id, "test").unwrap());

        apply_sync_record(
            &mut db,
            "remote-sync-1",
            "content",
            Some(r#"{"title":"Remote","body":"From cloud","category":"Sync"}"#),
            "test",
            1,
            false,
        )
        .unwrap();
        let active = list(&db, false).unwrap();
        assert!(
            active
                .iter()
                .any(|n| n.draft.title == "Remote" && n.draft.body == "From cloud")
        );

        apply_sync_record(
            &mut db,
            "remote-sync-1",
            "recycled",
            Some("true"),
            "test",
            2,
            false,
        )
        .unwrap();
        assert!(
            !list(&db, false)
                .unwrap()
                .iter()
                .any(|n| n.draft.title == "Remote")
        );
        assert!(
            list(&db, true)
                .unwrap()
                .iter()
                .any(|n| n.draft.title == "Remote")
        );

        apply_sync_record(&mut db, "remote-sync-1", "content", None, "test", 3, false).unwrap();
        assert!(
            !list(&db, true)
                .unwrap()
                .iter()
                .any(|n| n.draft.title == "Remote")
        );
    }
}
