use rusqlite::{Connection, OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::storage::Result;

// The existing Pane gallery enforces these import limits.
#[allow(dead_code)]
pub const GALLERY_BATCH_LIMIT: usize = 32;
#[allow(dead_code)]
const GALLERY_BYTE_LIMIT: u64 = 32 * 1024 * 1024;
#[allow(dead_code)]
const GALLERY_PIXEL_LIMIT: u64 = 16_000_000;

pub enum RecordMode<'a> {
    History,
    SeparateText,
    #[allow(dead_code)]
    Gallery(&'a str),
}

#[allow(dead_code)]
#[derive(Default)]
pub struct GalleryReport {
    pub added: usize,
    pub existing: usize,
    pub failures: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub id: i64,
    pub text: String,
    pub pinned: bool,
    pub files: bool,
    pub image: Option<PathBuf>,
    pub program: Option<String>,
    pub favorite: bool,
    pub archived: bool,
    pub details: Details,
    pub draft: Option<String>,
    pub copied_at: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Details {
    pub note: String,
    pub tags: Vec<String>,
    pub groups: Vec<String>,
}

pub const HTML: &str = "HTML Format";
pub const RTF: &str = "Rich Text Format";

pub enum Content {
    Text {
        plain: String,
        html: Option<Vec<u8>>,
        rtf: Option<Vec<u8>>,
    },
    Files {
        display: String,
        paths: Vec<u8>,
    },
    Image(Vec<u8>),
}

pub struct History {
    connection: Mutex<Connection>,
    assets: PathBuf,
}

impl History {
    pub fn open(directory: &Path) -> Result<Self> {
        std::fs::create_dir_all(directory)?;
        let mut connection = Connection::open(directory.join("clipboard.sqlite3"))?;
        connection.execute_batch("PRAGMA foreign_keys = ON;")?;
        let tx = connection.transaction()?;
        tx.execute_batch(
            "CREATE TABLE IF NOT EXISTS clipboard_entries (
                    id INTEGER PRIMARY KEY,
                    text TEXT NOT NULL,
                    kind TEXT NOT NULL,
                    identity BLOB NOT NULL,
                    pinned BOOLEAN NOT NULL DEFAULT 0,
                    sequence INTEGER NOT NULL,
                    copied_at INTEGER,
                    UNIQUE(kind, identity)
                );
             CREATE TABLE IF NOT EXISTS clipboard_formats (
                    entry_id INTEGER NOT NULL REFERENCES clipboard_entries(id) ON DELETE CASCADE,
                    name TEXT NOT NULL,
                    data BLOB NOT NULL,
                    PRIMARY KEY(entry_id, name)
                );
             CREATE TABLE IF NOT EXISTS clipboard_sources (
                    entry_id INTEGER PRIMARY KEY REFERENCES clipboard_entries(id) ON DELETE CASCADE,
                    program TEXT NOT NULL
                );
             CREATE TABLE IF NOT EXISTS clipboard_exclusions (
                    program TEXT PRIMARY KEY
                );
             CREATE TABLE IF NOT EXISTS clipboard_details (
                    entry_id INTEGER PRIMARY KEY REFERENCES clipboard_entries(id) ON DELETE CASCADE,
                    note TEXT NOT NULL DEFAULT '',
                    favorite BOOLEAN NOT NULL DEFAULT 0,
                    archived BOOLEAN NOT NULL DEFAULT 0
                );
             CREATE TABLE IF NOT EXISTS clipboard_labels (
                    entry_id INTEGER NOT NULL REFERENCES clipboard_entries(id) ON DELETE CASCADE,
                    kind TEXT NOT NULL CHECK (kind IN ('tag', 'group')),
                    name TEXT NOT NULL COLLATE NOCASE,
                    PRIMARY KEY(entry_id, kind, name)
                );
             CREATE TABLE IF NOT EXISTS clipboard_drafts (
                    entry_id INTEGER PRIMARY KEY REFERENCES clipboard_entries(id) ON DELETE CASCADE,
                    text TEXT NOT NULL
                );",
        )?;
        if !tx.column_exists(None, "clipboard_entries", "copied_at")? {
            tx.execute(
                "ALTER TABLE clipboard_entries ADD COLUMN copied_at INTEGER",
                [],
            )?;
        }
        if tx.table_exists(None, "clipboard_text")? {
            tx.execute_batch(
                "INSERT INTO clipboard_entries (id, text, kind, identity, pinned, sequence)
                    SELECT id, text, 'text', CAST(text AS BLOB), pinned, sequence FROM clipboard_text;
                 INSERT INTO clipboard_formats SELECT * FROM clipboard_text_formats;
                 DROP TABLE clipboard_text_formats;
                 DROP TABLE clipboard_text;",
            )?;
        }
        tx.commit()?;
        Ok(Self {
            connection: Mutex::new(connection),
            assets: directory.join("clipboard-images"),
        })
    }

    fn connection(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.connection
            .lock()
            .map_err(|_| io::Error::other("Clipboard storage lock was poisoned").into())
    }

    pub fn record(
        &self,
        content: &Content,
        program: Option<&str>,
        mode: RecordMode<'_>,
    ) -> Result<Option<i64>> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        let mut hash = String::new();
        let (text, kind, identity) = match content {
            Content::Text { plain, .. } => (plain.as_str(), "text", plain.as_bytes()),
            Content::Files { display, paths } => (display.as_str(), "files", paths.as_slice()),
            Content::Image(png) => {
                for byte in Sha256::digest(png) {
                    write!(&mut hash, "{byte:02x}").expect("writing to a String");
                }
                let asset = self.assets.join(format!("{hash}.png"));
                if !asset.try_exists()? {
                    std::fs::create_dir_all(&self.assets)?;
                    crate::storage::write_atomic(&asset, png)?;
                }
                ("Image", "image", hash.as_bytes())
            }
        };
        if text.is_empty() {
            return Ok(None);
        }
        if let RecordMode::Gallery(group) = mode {
            let matches: Option<i64> = transaction
                .query_row(
                    "SELECT id FROM clipboard_entries WHERE kind='image' AND identity=?1",
                    [identity],
                    |row| row.get(0),
                )
                .optional()?;
            let id = if let Some(id) = matches {
                id
            } else {
                let id = transaction.query_row(
                    "INSERT INTO clipboard_entries(text, kind, identity, sequence, copied_at)
                     SELECT ?1, 'image', ?2, coalesce(max(sequence), 0) + 1, unixepoch() FROM clipboard_entries
                     RETURNING id",
                    params![text, identity],
                    |row| row.get(0),
                )?;
                transaction.execute(
                    "INSERT INTO clipboard_details(entry_id, archived) VALUES (?1, 1)",
                    [id],
                )?;
                transaction.execute(
                    "INSERT INTO clipboard_sources(entry_id, program) VALUES (?1, 'Gallery')",
                    [id],
                )?;
                id
            };
            let attached = transaction.execute(
                "INSERT INTO clipboard_labels(entry_id, kind, name) VALUES (?1, 'group', ?2)
                 ON CONFLICT DO NOTHING",
                params![id, group],
            )? != 0;
            transaction.commit()?;
            return Ok(attached.then_some(id));
        }
        let id: i64 = transaction.query_row(
            "INSERT INTO clipboard_entries (text, kind, identity, sequence, copied_at)
             SELECT ?1, ?2, CASE WHEN ?4 AND ?2 = 'text'
                THEN CAST(x'00' || randomblob(32) AS BLOB) ELSE ?3 END,
                coalesce(max(sequence), 0) + 1, unixepoch() FROM clipboard_entries WHERE true
             ON CONFLICT(kind, identity) DO UPDATE
                SET sequence = excluded.sequence, copied_at = excluded.copied_at
             RETURNING id",
            params![
                text,
                kind,
                identity,
                matches!(mode, RecordMode::SeparateText)
            ],
            |row| row.get(0),
        )?;
        transaction.execute(
            "UPDATE clipboard_details SET archived = 0 WHERE entry_id = ?1",
            [id],
        )?;
        if let Some(program) = program {
            transaction.execute(
                "INSERT INTO clipboard_sources(entry_id, program) VALUES (?1, ?2)
                    ON CONFLICT(entry_id) DO UPDATE SET program = excluded.program",
                params![id, program],
            )?;
        } else {
            transaction.execute("DELETE FROM clipboard_sources WHERE entry_id = ?1", [id])?;
        }
        transaction.execute("DELETE FROM clipboard_formats WHERE entry_id = ?1", [id])?;
        if let Content::Text { html, rtf, .. } = content {
            for (name, bytes) in [(HTML, html), (RTF, rtf)] {
                if let Some(bytes) = bytes {
                    transaction.execute(
                        "INSERT INTO clipboard_formats(entry_id, name, data) VALUES (?1, ?2, ?3)",
                        params![id, name, bytes],
                    )?;
                }
            }
        }
        transaction.commit()?;
        Ok(Some(id))
    }

    #[allow(dead_code)]
    pub fn import_gallery(&self, paths: &[PathBuf], group: &str) -> Result<GalleryReport> {
        if paths.len() > GALLERY_BATCH_LIMIT {
            return Err(io::Error::other(format!(
                "Select up to {GALLERY_BATCH_LIMIT} images per import"
            ))
            .into());
        }
        let mut report = GalleryReport::default();
        for path in paths {
            match gallery_png(path)
                .and_then(|png| self.record(&Content::Image(png), None, RecordMode::Gallery(group)))
            {
                Ok(Some(_)) => report.added += 1,
                Ok(None) => report.existing += 1,
                Err(error) => report.failures.push(format!("{}: {error}", path.display())),
            }
        }
        Ok(report)
    }

    pub fn exclusions(&self) -> Result<Vec<String>> {
        let connection = self.connection()?;
        let mut query =
            connection.prepare("SELECT program FROM clipboard_exclusions ORDER BY program")?;
        Ok(query
            .query_map([], |row| row.get(0))?
            .collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_exclusions(&self, programs: &[String]) -> Result<()> {
        let mut connection = self.connection()?;
        let transaction = connection.transaction()?;
        transaction.execute("DELETE FROM clipboard_exclusions", [])?;
        for program in programs {
            transaction.execute(
                "INSERT INTO clipboard_exclusions(program) VALUES (?1)",
                [program],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    pub fn content(&self, id: i64, plain_only: bool) -> Result<Content> {
        let connection = self.connection()?;
        let (plain, kind): (String, String) = connection.query_row(
            "SELECT text, kind FROM clipboard_entries WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        if kind == "image" {
            if plain_only {
                return Err(io::Error::other("This image has no plain text").into());
            }
            let hash: String = connection.query_row(
                "SELECT CAST(identity AS TEXT) FROM clipboard_entries WHERE id = ?1",
                [id],
                |row| row.get(0),
            )?;
            return Ok(Content::Image(std::fs::read(
                self.assets.join(format!("{hash}.png")),
            )?));
        }
        if plain_only {
            return Ok(Content::Text {
                plain,
                html: None,
                rtf: None,
            });
        }
        if kind == "files" {
            let paths = connection.query_row(
                "SELECT identity FROM clipboard_entries WHERE id = ?1",
                [id],
                |row| row.get(0),
            )?;
            return Ok(Content::Files {
                display: plain,
                paths,
            });
        }
        let lookup = |name| {
            connection
                .query_row(
                    "SELECT data FROM clipboard_formats WHERE entry_id = ?1 AND name = ?2",
                    params![id, name],
                    |row| row.get(0),
                )
                .optional()
        };
        Ok(Content::Text {
            plain,
            html: lookup(HTML)?,
            rtf: lookup(RTF)?,
        })
    }

    pub fn set_draft(&self, id: i64, draft: Option<&str>) -> Result<()> {
        let connection = self.connection()?;
        if let Some(draft) = draft {
            connection.execute(
                "INSERT INTO clipboard_drafts(entry_id, text) VALUES (?1, ?2)
                 ON CONFLICT(entry_id) DO UPDATE SET text = excluded.text",
                params![id, draft],
            )?;
        } else {
            connection.execute("DELETE FROM clipboard_drafts WHERE entry_id = ?1", [id])?;
        }
        Ok(())
    }

    pub fn save_text_copy(&self, id: i64, text: &str) -> Result<i64> {
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        let original: String = tx.query_row(
            "SELECT text FROM clipboard_entries WHERE id = ?1 AND kind = 'text'",
            [id],
            |row| row.get(0),
        )?;
        if text.trim().is_empty() || text.contains('\0') || normalize_text(&original) == text {
            return Err(io::Error::other("Enter different, non-empty text").into());
        }
        let copy = tx.query_row(
            "INSERT INTO clipboard_entries (text, kind, identity, sequence, copied_at)
             SELECT ?1, 'text', CAST(x'00' || randomblob(32) AS BLOB), coalesce(max(sequence), 0) + 1, unixepoch()
               FROM clipboard_entries RETURNING id",
            [text],
            |row| row.get(0),
        )?;
        tx.execute("DELETE FROM clipboard_drafts WHERE entry_id = ?1", [id])?;
        tx.commit()?;
        Ok(copy)
    }

    pub fn export(&self, id: i64, path: &Path) -> Result<()> {
        let content = self.content(id, false)?;
        let (extension, bytes) = match &content {
            Content::Text { plain, .. } => ("txt", plain.as_bytes()),
            Content::Image(png) => ("png", png.as_slice()),
            Content::Files { .. } => {
                return Err(io::Error::other("Select a text or image entry").into());
            }
        };
        if !path
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case(extension))
        {
            return Err(io::Error::other(format!("Use a .{extension} file name")).into());
        }
        if self.assets.exists()
            && path
                .parent()
                .map(Path::canonicalize)
                .transpose()?
                .is_some_and(|parent| {
                    self.assets
                        .canonicalize()
                        .is_ok_and(|assets| parent.starts_with(assets))
                })
        {
            return Err(
                io::Error::other("Choose a location outside clipboard image storage").into(),
            );
        }
        crate::storage::write_atomic(path, bytes)?;
        Ok(())
    }

    pub fn entries(&self) -> Result<Vec<Entry>> {
        let connection = self.connection()?;
        let mut statement = connection.prepare(
            "SELECT entries.id, entries.text, pinned, kind = 'files',
                    CASE WHEN kind = 'image' THEN CAST(identity AS TEXT) END, sources.program,
                    coalesce(details.favorite, 0), coalesce(details.archived, 0), coalesce(details.note, ''),
                    drafts.text, entries.copied_at
               FROM clipboard_entries AS entries
               LEFT JOIN clipboard_sources AS sources ON sources.entry_id = entries.id
               LEFT JOIN clipboard_details AS details ON details.entry_id = entries.id
               LEFT JOIN clipboard_drafts AS drafts ON drafts.entry_id = entries.id
               ORDER BY pinned DESC, sequence DESC",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(Entry {
                id: row.get(0)?,
                text: row.get(1)?,
                pinned: row.get(2)?,
                files: row.get(3)?,
                image: row
                    .get::<_, Option<String>>(4)?
                    .map(|hash| self.assets.join(format!("{hash}.png"))),
                program: row.get(5)?,
                favorite: row.get(6)?,
                archived: row.get(7)?,
                details: Details {
                    note: row.get(8)?,
                    ..Details::default()
                },
                draft: row.get(9)?,
                copied_at: row.get(10)?,
            })
        })?;
        let mut entries = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        let indices: HashMap<_, _> = entries
            .iter()
            .enumerate()
            .map(|(index, entry)| (entry.id, index))
            .collect();
        let mut labels = connection
            .prepare("SELECT entry_id, kind, name FROM clipboard_labels ORDER BY name")?;
        let mut labels = labels.query([])?;
        while let Some(label) = labels.next()? {
            let id: i64 = label.get(0)?;
            if let Some(&index) = indices.get(&id) {
                let kind: String = label.get(1)?;
                let details = &mut entries[index].details;
                let destination = if kind == "tag" {
                    &mut details.tags
                } else {
                    &mut details.groups
                };
                destination.push(label.get(2)?);
            }
        }
        Ok(entries)
    }

    pub fn pin(&self, id: i64, pinned: bool) -> Result<()> {
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        tx.execute(
            "UPDATE clipboard_entries SET pinned = ?1 WHERE id = ?2",
            params![pinned, id],
        )?;
        if pinned {
            tx.execute(
                "UPDATE clipboard_details SET archived = 0 WHERE entry_id = ?1",
                [id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn favorite(&self, id: i64, favorite: bool) -> Result<()> {
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        tx.execute(
            "INSERT INTO clipboard_details(entry_id, favorite) VALUES (?1, ?2)
             ON CONFLICT(entry_id) DO UPDATE SET favorite = excluded.favorite",
            params![id, favorite],
        )?;
        let obsolete = !favorite && Self::uncollected_archive(&tx, id)?;
        let asset = if obsolete {
            Self::delete_entry(&tx, id)?
        } else {
            None
        };
        tx.commit()?;
        self.remove_asset(asset)
    }

    pub fn set_details(&self, id: i64, details: &Details) -> Result<()> {
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        tx.execute(
            "INSERT INTO clipboard_details(entry_id, note) VALUES (?1, ?2)
             ON CONFLICT(entry_id) DO UPDATE SET note = excluded.note",
            params![id, details.note],
        )?;
        tx.execute("DELETE FROM clipboard_labels WHERE entry_id = ?1", [id])?;
        for (kind, labels) in [("tag", &details.tags), ("group", &details.groups)] {
            for label in labels {
                tx.execute(
                    "INSERT INTO clipboard_labels(entry_id, kind, name) VALUES (?1, ?2, ?3)",
                    params![id, kind, label],
                )?;
            }
        }
        let obsolete = details.groups.is_empty() && Self::uncollected_archive(&tx, id)?;
        let asset = if obsolete {
            Self::delete_entry(&tx, id)?
        } else {
            None
        };
        tx.commit()?;
        self.remove_asset(asset)
    }

    pub fn remove(&self, id: i64) -> Result<()> {
        let mut connection = self.connection()?;
        let tx = connection.transaction()?;
        let archive = tx.query_row(
            "SELECT coalesce((SELECT archived FROM clipboard_details WHERE entry_id = ?1), 0) = 0
              AND (coalesce((SELECT favorite FROM clipboard_details WHERE entry_id = ?1), 0)
                OR EXISTS(SELECT 1 FROM clipboard_labels WHERE entry_id = ?1 AND kind = 'group'))",
            [id],
            |row| row.get::<_, bool>(0),
        )?;
        if archive {
            tx.execute(
                "UPDATE clipboard_entries SET pinned = 0 WHERE id = ?1",
                [id],
            )?;
            tx.execute("DELETE FROM clipboard_drafts WHERE entry_id = ?1", [id])?;
            tx.execute(
                "UPDATE clipboard_details SET archived = 1 WHERE entry_id = ?1",
                [id],
            )?;
            tx.commit()?;
            return Ok(());
        }
        let asset = Self::delete_entry(&tx, id)?;
        tx.commit()?;
        self.remove_asset(asset)
    }

    fn uncollected_archive(db: &Connection, id: i64) -> rusqlite::Result<bool> {
        db.query_row(
            "SELECT archived AND NOT favorite
                AND NOT EXISTS(SELECT 1 FROM clipboard_labels WHERE entry_id = ?1 AND kind = 'group')
               FROM clipboard_details WHERE entry_id = ?1",
            [id],
            |row| row.get(0),
        )
    }

    fn delete_entry(db: &Connection, id: i64) -> rusqlite::Result<Option<String>> {
        db.query_row(
            "DELETE FROM clipboard_entries WHERE id = ?1
                 RETURNING CASE WHEN kind = 'image' THEN CAST(identity AS TEXT) END",
            [id],
            |row| row.get::<_, Option<String>>(0),
        )
        .optional()
        .map(Option::flatten)
    }

    fn remove_asset(&self, asset: Option<String>) -> Result<()> {
        if let Some(hash) = asset {
            match std::fs::remove_file(self.assets.join(format!("{hash}.png"))) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

#[allow(dead_code)]
fn gallery_png(path: &Path) -> Result<Vec<u8>> {
    use image::{ImageFormat, ImageReader};
    let file = std::fs::File::open(path)?;
    let mut bytes = Vec::new();
    file.take(GALLERY_BYTE_LIMIT + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > GALLERY_BYTE_LIMIT {
        return Err(io::Error::other("Image exceeds the 32 MiB gallery limit").into());
    }
    let format = image::guess_format(&bytes)?;
    if !matches!(
        format,
        ImageFormat::Png | ImageFormat::Jpeg | ImageFormat::Bmp
    ) {
        return Err(io::Error::other("Choose a PNG, JPEG or BMP image").into());
    }
    let (width, height) =
        ImageReader::with_format(io::Cursor::new(&bytes), format).into_dimensions()?;
    if u64::from(width) * u64::from(height) > GALLERY_PIXEL_LIMIT {
        return Err(io::Error::other("Image exceeds the 16 megapixel gallery limit").into());
    }
    let decoded = image::load_from_memory_with_format(&bytes, format)?;
    if format == ImageFormat::Png {
        return Ok(bytes);
    }
    let mut png = io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(decoded.into_rgba8()).write_to(&mut png, ImageFormat::Png)?;
    let png = png.into_inner();
    if png.len() as u64 > GALLERY_BYTE_LIMIT {
        return Err(io::Error::other("Converted image exceeds the 32 MiB gallery limit").into());
    }
    Ok(png)
}

pub fn normalize_text(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\r', "\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gallery_archives_images_without_duplicating_memberships() {
        let data = tempfile::tempdir().unwrap();
        let history = History::open(data.path()).unwrap();
        let file = data.path().join("source.bmp");
        image::RgbImage::from_pixel(5, 4, image::Rgb([42, 17, 3]))
            .save(&file)
            .unwrap();
        let missing = data.path().join("missing.jpg");
        let first = history
            .import_gallery(&[file.clone(), missing], "Gallery")
            .unwrap();
        assert_eq!(
            (first.added, first.existing, first.failures.len()),
            (1, 0, 1)
        );
        let again = history
            .import_gallery(std::slice::from_ref(&file), "Gallery")
            .unwrap();
        assert_eq!((again.added, again.existing), (0, 1));
        history.import_gallery(&[file], "Design").unwrap();
        let entries = history.entries().unwrap();
        let (entry, others) = entries.split_first().unwrap();
        assert!(others.is_empty());
        assert!(entry.archived);
        assert_eq!(entry.details.groups, ["Design", "Gallery"]);
        let output = data.path().join("export.png");
        history.export(entry.id, &output).unwrap();
        let exported = image::open(output).unwrap().to_rgb8();
        assert_eq!(exported.dimensions(), (5, 4));
        assert_eq!(exported.get_pixel(0, 0).0, [42, 17, 3]);
    }
}
