use crate::ocr;
use rusqlite::backup::{Backup, StepResult};
use rusqlite::{Connection, OpenFlags, OptionalExtension, params};
use std::{io, path::Path};

pub struct Entry {
    pub id: i64,
    pub label: String,
}

pub struct Saved {
    pub id: i64,
    pub original: ocr::Recognition,
    pub revisions: Vec<String>,
}

fn open(directory: &Path) -> crate::storage::Result<Connection> {
    std::fs::create_dir_all(directory)?;
    let db = Connection::open(directory.join("ocr.sqlite3"))?;
    db.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE IF NOT EXISTS recognition (
             id INTEGER PRIMARY KEY AUTOINCREMENT,
             image BLOB NOT NULL,
             lines TEXT NOT NULL,
             created_at TEXT NOT NULL DEFAULT CURRENT_TIMESTAMP
         );
         CREATE TABLE IF NOT EXISTS revision (
             id INTEGER PRIMARY KEY,
             recognition INTEGER NOT NULL REFERENCES recognition(id) ON DELETE CASCADE,
             text TEXT NOT NULL
         );
         CREATE INDEX IF NOT EXISTS revision_recognition ON revision(recognition, id);",
    )?;
    Ok(db)
}

pub fn list(directory: &Path) -> crate::storage::Result<Vec<Entry>> {
    let db = open(directory)?;
    let mut query = db.prepare("SELECT id, created_at FROM recognition ORDER BY id DESC")?;
    let rows = query.query_map([], |row| {
        Ok(Entry {
            id: row.get(0)?,
            label: row.get(1)?,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn archive(directory: &Path, recognition: &ocr::Recognition) -> crate::storage::Result<i64> {
    let db = open(directory)?;
    let lines = serde_json::to_string(&recognition.lines)?;
    Ok(db.query_row(
        "INSERT INTO recognition(image, lines) VALUES (?1, ?2) RETURNING id",
        params![recognition.image.bytes.as_slice(), lines],
        |row| row.get(0),
    )?)
}

pub fn load(directory: &Path, id: i64) -> crate::storage::Result<Saved> {
    let mut db = open(directory)?;
    let tx = db.transaction()?;
    let (image, lines): (Vec<u8>, String) = tx.query_row(
        "SELECT image, lines FROM recognition WHERE id = ?1",
        [id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let original = ocr::Recognition {
        image: ocr::preview(image)?,
        lines: serde_json::from_str(&lines)?,
        backend: crate::i18n::tr("OCR 归档结果", "Archived OCR result").to_owned(),
    };
    let revisions = tx
        .prepare("SELECT text FROM revision WHERE recognition = ?1 ORDER BY id DESC")?
        .query_map([id], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    tx.commit()?;
    Ok(Saved {
        id,
        original,
        revisions,
    })
}

pub fn revise(directory: &Path, id: i64, text: &str, original: &str) -> crate::storage::Result<()> {
    let mut db = open(directory)?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let previous: Option<String> = tx
        .query_row(
            "SELECT text FROM revision WHERE recognition = ?1 ORDER BY id DESC LIMIT 1",
            [id],
            |row| row.get(0),
        )
        .optional()?;
    if previous.as_deref().unwrap_or(original) != text {
        tx.execute(
            "INSERT INTO revision(recognition, text) VALUES (?1, ?2)",
            params![id, text],
        )?;
    }
    tx.commit()?;
    Ok(())
}

pub fn remove(directory: &Path, id: i64) -> crate::storage::Result<()> {
    let db = open(directory)?;
    db.execute("DELETE FROM recognition WHERE id = ?1", [id])?;
    Ok(())
}

pub fn backup(directory: &Path, destination: &Path) -> crate::storage::Result<()> {
    let db = open(directory)?;
    let parent = destination
        .parent()
        .ok_or_else(|| io::Error::other("The backup has no parent directory"))?;
    let output = tempfile::NamedTempFile::new_in(parent)?;
    {
        let mut target = Connection::open(output.path())?;
        copy_database(&db, &mut target)?;
    }
    output.as_file().sync_all()?;
    output.persist(destination)?;
    Ok(())
}

pub fn restore(directory: &Path, source: &Path) -> crate::storage::Result<()> {
    let mut target = open(directory)?;
    let backup = Connection::open_with_flags(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    // Keep the source read transaction open from validation through the copy.
    backup.execute_batch("BEGIN")?;
    let schema = |db: &Connection| -> rusqlite::Result<Vec<(String, String)>> {
        db.prepare("SELECT name, sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY name")?
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect()
    };
    if schema(&backup)? != schema(&target)?
        || backup.query_row("PRAGMA quick_check", [], |row| row.get::<_, String>(0))? != "ok"
        || backup
            .query_row("SELECT 1 FROM pragma_foreign_key_check", [], |_| Ok(()))
            .optional()?
            .is_some()
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Invalid Pane OCR history backup",
        )
        .into());
    }
    copy_database(&backup, &mut target)
}

fn copy_database(source: &Connection, destination: &mut Connection) -> crate::storage::Result<()> {
    if matches!(
        Backup::new(source, destination)?.step(-1)?,
        StepResult::Done
    ) {
        Ok(())
    } else {
        Err(io::Error::other("The OCR history database is busy").into())
    }
}
