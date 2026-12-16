use crate::{plugins, storage, sync::SyncStore};
use base64::{Engine, engine::general_purpose::STANDARD};
use flate2::{Compression, read::GzDecoder, write::GzEncoder};
use rusqlite::{
    Connection, OpenFlags,
    backup::{Backup, StepResult},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};

const PLUGIN_SYNC_SNAPSHOT: &str = "plugin-sync-settings.json";
const RESTORE_PREFIX: &str = ".restore-backup-";
const RESTORE_JOURNAL: &str = ".backup-restore.json";
const RESTORE_ORIGINALS: &str = ".backup-restore-originals";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransferScope {
    pub settings: bool,
    pub launcher: bool,
    pub clipboard: bool,
    pub notes: bool,
    pub screenshots_ocr: bool,
    pub ai_config: bool,
    pub plugins: bool,
    pub desktop_cards: bool,
}

impl TransferScope {
    fn includes(&self, path: &Path) -> bool {
        // Restore only files owned by the exported modules. A valid checksum
        // alone cannot authorize replacing device credentials or sync databases.
        let mut parts = path.iter();
        let Some(root) = parts.next().and_then(|part| part.to_str()) else {
            return false;
        };
        if parts.next().is_some() {
            return match root {
                "clipboard-images" => self.clipboard,
                "note-attachments" => self.notes,
                "screenshots" => self.screenshots_ocr,
                "plugins" => self.plugins,
                _ => false,
            };
        }
        match root {
            "host-settings.json" | "folder-jump.json" | "super-panel.json" => self.settings,
            "launcher-state.json" | "launcher-portable.json" => self.launcher,
            "clipboard.sqlite3" => self.clipboard,
            "notes.sqlite3" | "note-capsules.json" => self.notes,
            "screenshots.sqlite3" | "ocr.sqlite3" | "ocr-history.sqlite3" => self.screenshots_ocr,
            "ai.json"
            | "translation.sqlite3"
            | "translation-history.sqlite3"
            | "dictionary-history.sqlite3" => self.ai_config,
            "desktop-cards.json" | "card-workspace.json" => self.desktop_cards,
            PLUGIN_SYNC_SNAPSHOT => self.plugins,
            _ => false,
        }
    }

    pub fn all() -> Self {
        Self {
            settings: true,
            launcher: true,
            clipboard: true,
            notes: true,
            screenshots_ocr: true,
            ai_config: true,
            plugins: true,
            desktop_cards: true,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct BackupEntry {
    relative_path: String,
    sha256: String,
    data_b64: String,
}

#[derive(Serialize, Deserialize)]
struct BackupArchive {
    format_version: u32,
    created_at: String,
    scope: TransferScope,
    entries: Vec<BackupEntry>,
}

#[derive(Clone, Debug)]
pub struct TransferSummary {
    pub files: usize,
    pub bytes: usize,
}

pub fn export_backup(
    data_dir: &Path,
    destination: &Path,
    scope: TransferScope,
) -> crate::storage::Result<TransferSummary> {
    let mut paths = Vec::new();
    if scope.settings {
        push_if_exists(data_dir, "host-settings.json", &mut paths);
        push_if_exists(data_dir, "folder-jump.json", &mut paths);
        push_if_exists(data_dir, "super-panel.json", &mut paths);
    }
    if scope.launcher {
        push_if_exists(data_dir, "launcher-state.json", &mut paths);
        push_if_exists(data_dir, "launcher-portable.json", &mut paths);
    }
    if scope.clipboard {
        push_if_exists(data_dir, "clipboard.sqlite3", &mut paths);
        collect_dir(data_dir, Path::new("clipboard-images"), &mut paths)?;
    }
    if scope.notes {
        push_if_exists(data_dir, "notes.sqlite3", &mut paths);
        push_if_exists(data_dir, "note-capsules.json", &mut paths);
        collect_dir(data_dir, Path::new("note-attachments"), &mut paths)?;
    }
    if scope.screenshots_ocr {
        push_if_exists(data_dir, "screenshots.sqlite3", &mut paths);
        push_if_exists(data_dir, "ocr.sqlite3", &mut paths);
        collect_dir(data_dir, Path::new("screenshots"), &mut paths)?;
    }
    if scope.ai_config {
        push_if_exists(data_dir, "ai.json", &mut paths);
        push_if_exists(data_dir, "translation.sqlite3", &mut paths);
        push_if_exists(data_dir, "dictionary-history.sqlite3", &mut paths);
    }
    if scope.plugins {
        collect_dir(data_dir, Path::new("plugins"), &mut paths)?;
    }
    if scope.desktop_cards {
        push_if_exists(data_dir, "desktop-cards.json", &mut paths);
        push_if_exists(data_dir, "card-workspace.json", &mut paths);
    }

    let mut entries = Vec::with_capacity(paths.len());
    let mut total_bytes = 0usize;
    let mut append = |relative_path: String, bytes: Vec<u8>| {
        total_bytes += bytes.len();
        entries.push(BackupEntry {
            relative_path,
            sha256: sha256_hex(&bytes),
            data_b64: STANDARD.encode(&bytes),
        });
    };
    let snapshots = tempfile::tempdir()?;
    let mut files = BTreeMap::new();
    let mut required_assets = Vec::new();
    for rel in &paths {
        check_backup_path(data_dir, rel)?;
        if rel
            .extension()
            .is_some_and(|extension| extension == "sqlite3")
        {
            let source =
                Connection::open_with_flags(data_dir.join(rel), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let snapshot = snapshots.path().join(rel);
            fs::create_dir_all(snapshot.parent().expect("snapshot parent directory"))?;
            let mut target = Connection::open(&snapshot)?;
            if !matches!(
                Backup::new(&source, &mut target)?.step(-1)?,
                StepResult::Done
            ) {
                return Err(
                    io::Error::other(format!("Database is busy: {}", rel.display())).into(),
                );
            }
            if rel == Path::new("notes.sqlite3") {
                for path in target
                    .prepare("SELECT path FROM note_attachments")?
                    .query_map([], |row| row.get::<_, String>(0))?
                {
                    let path = PathBuf::from(path?);
                    let name = path
                        .file_name()
                        .ok_or_else(|| io::Error::other("Invalid note attachment path"))?;
                    required_assets.push(Path::new("note-attachments").join(name));
                }
            } else if rel == Path::new("clipboard.sqlite3") {
                for identity in target
                    .prepare(
                        "SELECT CAST(identity AS TEXT) FROM clipboard_entries WHERE kind='image'",
                    )?
                    .query_map([], |row| row.get::<_, String>(0))?
                {
                    required_assets
                        .push(Path::new("clipboard-images").join(format!("{}.png", identity?)));
                }
            } else if rel == Path::new("screenshots.sqlite3") {
                for image in target.prepare("SELECT s.id,p.revision FROM screenshots s LEFT JOIN pinned_images p USING(id)")?
                    .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)))?
                {
                    let (id, revision) = image?;
                    if let Some(revision) = revision {
                        for file in ["image.png", "source.png", "document.json"] {
                            required_assets.push(Path::new("screenshots").join(&id).join(&revision).join(file));
                        }
                    } else {
                        required_assets.push(Path::new("screenshots").join(format!("{id}.png")));
                    }
                }
            }
            drop(target);
            files.insert(rel.clone(), fs::read(snapshot)?);
        }
    }
    // Each database has a committed SQLite snapshot. Every referenced immutable
    // asset must also be readable, otherwise export fails before replacing the backup.
    // Independent feature databases are snapshots at their own capture times.
    for rel in paths.into_iter().chain(required_assets) {
        if !files.contains_key(&rel) {
            check_backup_path(data_dir, &rel)?;
            files.insert(rel.clone(), fs::read(data_dir.join(&rel))?);
        }
    }
    for (rel, mut bytes) in files {
        if rel == Path::new("host-settings.json") {
            let mut settings: serde_json::Map<String, serde_json::Value> =
                serde_json::from_slice(&bytes)?;
            if settings.remove("pending_sync").is_some() {
                bytes = serde_json::to_vec_pretty(&settings)?;
            }
        }
        append(rel.to_string_lossy().replace('\\', "/"), bytes);
    }
    if scope.plugins {
        let store = SyncStore::open(data_dir)?;
        let mut settings = BTreeMap::new();
        for plugin in plugins::list(data_dir)? {
            for field in plugin.sync_fields() {
                if let Some(payload) = store.read_plugin_setting(&field)? {
                    settings.insert(field, serde_json::from_str::<serde_json::Value>(&payload)?);
                }
            }
        }
        if !settings.is_empty() {
            append(PLUGIN_SYNC_SNAPSHOT.into(), serde_json::to_vec(&settings)?);
        }
    }
    let archive = BackupArchive {
        format_version: 1,
        created_at: chrono::Utc::now().to_rfc3339(),
        scope,
        entries,
    };
    let json = serde_json::to_vec(&archive)?;
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&json)?;
    let compressed = encoder.finish()?;
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent)?;
    }
    storage::write_atomic(destination, &compressed)?;
    Ok(TransferSummary {
        files: archive.entries.len(),
        bytes: total_bytes,
    })
}

pub struct PreparedBackup {
    files: Vec<(PathBuf, Vec<u8>)>,
    plugin_sync_settings: Option<BTreeMap<String, serde_json::Value>>,
    summary: TransferSummary,
}

pub fn prepare_import(archive_path: &Path) -> crate::storage::Result<PreparedBackup> {
    let raw = fs::read(archive_path)?;
    let mut decoder = GzDecoder::new(&raw[..]);
    let mut json_bytes = Vec::new();
    decoder.read_to_end(&mut json_bytes)?;
    let archive: BackupArchive = serde_json::from_slice(&json_bytes)?;
    if archive.format_version != 1 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "Unsupported backup format version {}",
                archive.format_version
            ),
        )
        .into());
    }
    // Validate every path and SHA-256 checksum BEFORE modifying anything on disk.
    let mut decoded = Vec::with_capacity(archive.entries.len());
    let mut total_bytes = 0usize;
    let mut plugin_sync_settings = None;
    let mut seen = std::collections::HashSet::new();
    for entry in &archive.entries {
        let mut rel = safe_relative(&entry.relative_path)?;
        // Early v1 exporters listed the history files under these older names.
        // Normalize before checking duplicates so neither copy can overwrite the other.
        if rel == Path::new("ocr-history.sqlite3") {
            rel = "ocr.sqlite3".into();
        } else if rel == Path::new("translation-history.sqlite3") {
            rel = "translation.sqlite3".into();
        }
        if !archive.scope.includes(&rel) || !seen.insert(rel.to_string_lossy().to_lowercase()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Unexpected or duplicate backup entry: {}", rel.display()),
            )
            .into());
        }
        let bytes = STANDARD.decode(&entry.data_b64)?;
        if sha256_hex(&bytes) != entry.sha256 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!("Integrity check failed for {}", entry.relative_path),
            )
            .into());
        }
        total_bytes += bytes.len();
        if rel == Path::new(PLUGIN_SYNC_SNAPSHOT) {
            let settings: BTreeMap<String, serde_json::Value> = serde_json::from_slice(&bytes)?;
            // The setting field is a SHA-256 digest with each nibble encoded as a letter.
            if !archive.scope.plugins
                || plugin_sync_settings.is_some()
                || settings.keys().any(|field| {
                    field.len() != 64 || !field.bytes().all(|byte| (b'a'..=b'p').contains(&byte))
                })
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid plugin sync snapshot",
                )
                .into());
            }
            plugin_sync_settings = Some(settings);
        } else {
            decoded.push((rel, bytes));
        }
    }
    Ok(PreparedBackup {
        files: decoded,
        plugin_sync_settings,
        summary: TransferSummary {
            files: archive.entries.len(),
            bytes: total_bytes,
        },
    })
}

pub fn stage_import(
    data_dir: &Path,
    archive_path: &Path,
) -> crate::storage::Result<tempfile::TempPath> {
    let mut staged = tempfile::Builder::new()
        .prefix(RESTORE_PREFIX)
        .tempfile_in(data_dir)?;
    io::copy(&mut fs::File::open(archive_path)?, staged.as_file_mut())?;
    prepare_import(staged.path())?;
    staged.as_file().sync_all()?;
    Ok(staged.into_temp_path())
}

pub fn apply_staged_import(
    data_dir: &Path,
    path: &Path,
) -> crate::storage::Result<TransferSummary> {
    if !path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.starts_with(RESTORE_PREFIX))
        || path.parent().map(Path::canonicalize).transpose()? != Some(data_dir.canonicalize()?)
    {
        return Err(
            io::Error::new(io::ErrorKind::InvalidInput, "Invalid staged backup path").into(),
        );
    }
    let result = prepare_import(path).and_then(|backup| backup.apply(data_dir));
    if let Err(error) = fs::remove_file(path) {
        return Err(io::Error::other(match result {
            Ok(_) => format!(
                "Backup restored; could not remove staged file {}: {error}",
                path.display()
            ),
            Err(restore_error) => format!(
                "{restore_error}. Could not remove staged file {}: {error}",
                path.display()
            ),
        })
        .into());
    }
    result
}

impl PreparedBackup {
    pub fn apply(mut self, data_dir: &Path) -> crate::storage::Result<TransferSummary> {
        fs::create_dir_all(data_dir)?;
        for (relative, bytes) in &mut self.files {
            check_backup_path(data_dir, relative)?;
            if relative == Path::new("notes.sqlite3") {
                // The archive is a local snapshot, not a request to replay its
                // uploads against the destination's newer sync cursor.
                let scratch = tempfile::tempdir()?;
                let staged = scratch.path().join("notes.sqlite3");
                fs::write(&staged, &*bytes)?;
                let mut restored = crate::notes::open(&staged)?;
                restored.execute_batch(
                    "CREATE TEMP TABLE archived_revisions AS
                        SELECT context,revision,note_id FROM note_sync_pending;
                     DELETE FROM note_sync_pending;",
                )?;
                let local = data_dir.join("notes.sqlite3");
                if local.try_exists()? {
                    let source =
                        Connection::open_with_flags(&local, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
                    if source.table_exists(None, "note_sync_pending")? {
                        restored
                            .execute("ATTACH DATABASE ?1 AS device", [local.to_string_lossy()])?;
                        let tx = restored.transaction()?;
                        // A transfer removes the local journal row before network
                        // acknowledgement. Include those notes even for an inactive pairing.
                        tx.execute_batch("CREATE TEMP TABLE keep_notes(note_id INTEGER PRIMARY KEY);
                            INSERT INTO keep_notes SELECT DISTINCT note_id FROM device.note_sync_pending;
                            INSERT OR IGNORE INTO keep_notes
                            SELECT m.note_id FROM device.note_sync_scoped_map m
                            JOIN device.note_sync_conflicts c USING(context,sync_id);")?;
                        let mut contexts =
                            tx.prepare("SELECT DISTINCT context FROM device.note_sync_scoped_map")?;
                        for context in contexts.query_map([], |row| row.get::<_, String>(0))? {
                            let context = context?;
                            let relative = Path::new("sync-contexts")
                                .join(&context)
                                .join("sync.sqlite3");
                            check_backup_path(data_dir, &relative)?;
                            let sync_path = data_dir.join(relative);
                            if !sync_path.try_exists()? {
                                continue;
                            }
                            let sync = Connection::open_with_flags(
                                sync_path,
                                OpenFlags::SQLITE_OPEN_READ_ONLY,
                            )?;
                            let mut pending = sync.prepare(
                                "SELECT entity FROM sync_outbox WHERE kind='note'
                                UNION SELECT entity FROM sync_conflicts WHERE kind='note'",
                            )?;
                            for entity in pending.query_map([], |row| row.get::<_, String>(0))? {
                                tx.execute("INSERT OR IGNORE INTO keep_notes
                                    SELECT note_id FROM device.note_sync_scoped_map WHERE context=?1 AND sync_id=?2",
                                    rusqlite::params![context,entity?])?;
                            }
                        }
                        drop(contexts);
                        // Before a first upload, the journal revision is the
                        // only stable identity shared by the device and archive.
                        let ids = tx
                            .prepare("SELECT note_id FROM keep_notes")?
                            .query_map([], |row| row.get::<_, i64>(0))?
                            .collect::<rusqlite::Result<Vec<_>>>()?;
                        for old in ids {
                            let matched: Option<i64> = tx.query_row(
                                "SELECT min(note_id) FROM (
                                   SELECT m.note_id FROM main.note_sync_scoped_map m
                                   JOIN device.note_sync_scoped_map d USING(context,sync_id) WHERE d.note_id=?1
                                   UNION SELECT a.note_id FROM archived_revisions a
                                   JOIN device.note_sync_pending p USING(context,revision) WHERE p.note_id=?1
                                 )",
                                [old],|row|row.get(0))?;
                            let id = if let Some(id) = matched {
                                tx.execute(
                                    "INSERT INTO note_versions(note_id,title,body,saved)
                                    SELECT id,title,body,unixepoch() FROM notes WHERE id=?1
                                    AND (title,body)<>(SELECT title,body FROM device.notes WHERE id=?2)",
                                    [id,old],
                                )?;
                                tx.execute("UPDATE notes SET (title,body,category,updated,deleted)=
                                    (SELECT title,body,category,updated,deleted FROM device.notes WHERE id=?1)
                                    WHERE id=?2",rusqlite::params![old,id])?;
                                id
                            } else {
                                tx.query_row("INSERT INTO notes(title,body,category,updated,deleted)
                                    SELECT title,body,category,updated,deleted FROM device.notes WHERE id=?1 RETURNING id",
                                    [old],|row|row.get(0))?
                            };
                            let ids = [old, id];
                            tx.execute("INSERT INTO note_sync_scoped_map(context,note_id,sync_id)
                                SELECT context,?2,sync_id FROM device.note_sync_scoped_map WHERE note_id=?1
                                ON CONFLICT(context,note_id) DO UPDATE SET sync_id=excluded.sync_id",ids)?;
                            tx.execute("INSERT INTO note_sync_pending(context,note_id,revision,title,body,category,deleted)
                                SELECT context,?2,revision,title,body,category,deleted FROM device.note_sync_pending WHERE note_id=?1",ids)?;
                            tx.execute("INSERT INTO note_attachments(note_id,path,created_at)
                                SELECT ?2,path,created_at FROM device.note_attachments a WHERE note_id=?1
                                AND NOT EXISTS(SELECT 1 FROM main.note_attachments b WHERE b.note_id=?2 AND b.path=a.path)",ids)?;
                        }
                        tx.execute_batch("INSERT OR REPLACE INTO main.note_sync_conflicts
                            SELECT * FROM device.note_sync_conflicts;
                            INSERT INTO main.note_remote_versions(context,sync_id,field,version)
                            SELECT v.context,v.sync_id,v.field,v.version FROM device.note_remote_versions v
                            JOIN device.note_sync_scoped_map m USING(context,sync_id)
                            JOIN keep_notes k ON k.note_id=m.note_id WHERE true
                            ON CONFLICT(context,sync_id,field) DO UPDATE SET version=max(version,excluded.version);")?;
                        tx.commit()?;
                    }
                }
                drop(restored);
                *bytes = fs::read(staged)?;
            }
            if relative == Path::new("host-settings.json") {
                // Older archives include pending_sync. Only the destination's
                // current pending writes belong to its paired devices.
                let mut settings: serde_json::Map<String, serde_json::Value> =
                    serde_json::from_slice(bytes)?;
                let removed = settings.remove("pending_sync").is_some();
                let path = data_dir.join(&*relative);
                if path.try_exists()? {
                    let mut current: serde_json::Map<String, serde_json::Value> =
                        serde_json::from_slice(&fs::read(path)?)?;
                    if let Some(pending) = current.remove("pending_sync") {
                        settings.insert("pending_sync".into(), pending);
                    }
                }
                if removed || settings.contains_key("pending_sync") {
                    *bytes = serde_json::to_vec_pretty(&settings)?;
                }
            }
        }
        let mut journal = RestoreJournal::begin(data_dir, &self.files)?;
        for (written, (relative, bytes)) in self.files.iter().enumerate() {
            if let Err(error) = write_restored_file(&data_dir.join(relative), bytes) {
                if let Err(recovery_error) = journal.rollback(data_dir, written) {
                    return Err(io::Error::other(format!(
                        "{error}. Backup rollback is pending: {recovery_error}"
                    ))
                    .into());
                }
                return Err(error.into());
            }
        }
        // Once every file is in place, committing the plugin transaction is idempotent.
        // Recovery repeats only that transaction if the process stops during this phase.
        journal.plugin_settings = Some(self.plugin_sync_settings.unwrap_or_default());
        journal.persist(data_dir)?;
        journal.finish(data_dir)?;
        Ok(self.summary)
    }
}

#[derive(Serialize, Deserialize)]
struct RestoreJournal {
    originals: Vec<(PathBuf, bool)>,
    plugin_settings: Option<BTreeMap<String, serde_json::Value>>,
}

impl RestoreJournal {
    fn begin(data_dir: &Path, files: &[(PathBuf, Vec<u8>)]) -> crate::storage::Result<Self> {
        if data_dir.join(RESTORE_JOURNAL).try_exists()? {
            return Err(io::Error::other("A backup restore is pending").into());
        }
        let copies = data_dir.join(RESTORE_ORIGINALS);
        remove_originals(&copies)?;
        fs::create_dir(&copies)?;
        let mut originals = Vec::with_capacity(files.len());
        for (index, (relative, _)) in files.iter().enumerate() {
            let source = match fs::File::open(data_dir.join(relative)) {
                Ok(source) => Some(source),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error.into()),
            };
            let existed = source.is_some();
            if let Some(mut source) = source {
                let mut copy = fs::File::create(copies.join(index.to_string()))?;
                io::copy(&mut source, &mut copy)?;
                copy.sync_all()?;
            }
            originals.push((relative.clone(), existed));
        }
        let journal = Self {
            originals,
            plugin_settings: None,
        };
        journal.persist(data_dir)?;
        Ok(journal)
    }

    fn persist(&self, data_dir: &Path) -> crate::storage::Result<()> {
        storage::write_atomic(&data_dir.join(RESTORE_JOURNAL), &serde_json::to_vec(self)?)?;
        Ok(())
    }

    fn rollback(&self, data_dir: &Path, written: usize) -> crate::storage::Result<()> {
        let copies = data_dir.join(RESTORE_ORIGINALS);
        for (index, (relative, existed)) in self.originals.iter().take(written).enumerate().rev() {
            let relative = safe_relative(&relative.to_string_lossy())?;
            check_backup_path(data_dir, &relative)?;
            let target = data_dir.join(relative);
            if *existed {
                let original = fs::read(copies.join(index.to_string()))?;
                let unchanged = fs::read(&target).is_ok_and(|current| current == original);
                if !unchanged {
                    write_restored_file(&target, &original)?;
                }
            } else {
                match fs::remove_file(&target) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
        }
        self.finish(data_dir)
    }

    fn finish(&self, data_dir: &Path) -> crate::storage::Result<()> {
        if let Some(settings) = &self.plugin_settings
            && !settings.is_empty()
        {
            SyncStore::open(data_dir)?.restore_plugin_settings(settings.clone())?;
        }
        // Commit by removing the journal before deleting recovery copies.
        fs::remove_file(data_dir.join(RESTORE_JOURNAL))?;
        remove_originals(&data_dir.join(RESTORE_ORIGINALS))?;
        Ok(())
    }
}

fn write_restored_file(target: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    storage::write_atomic(target, bytes).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("Could not replace {}: {error}", target.display()),
        )
    })
}

fn remove_originals(directory: &Path) -> io::Result<()> {
    match fs::remove_dir_all(directory) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

pub fn recover_interrupted_import(data_dir: &Path) -> crate::storage::Result<Option<String>> {
    let bytes = match fs::read(data_dir.join(RESTORE_JOURNAL)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            remove_originals(&data_dir.join(RESTORE_ORIGINALS))?;
            return Ok(None);
        }
        Err(error) => return Err(error.into()),
    };
    let journal: RestoreJournal = serde_json::from_slice(&bytes)?;
    if journal.plugin_settings.is_some() {
        journal.finish(data_dir)?;
        Ok(Some("Completed the interrupted backup restore".into()))
    } else {
        journal.rollback(data_dir, journal.originals.len())?;
        Ok(Some("Rolled back the interrupted backup restore".into()))
    }
}

pub fn import_recovery_pending(data_dir: &Path) -> io::Result<bool> {
    data_dir.join(RESTORE_JOURNAL).try_exists()
}

fn push_if_exists(root: &Path, rel: &str, out: &mut Vec<PathBuf>) {
    let path = PathBuf::from(rel);
    if root.join(&path).is_file() {
        out.push(path);
    }
}

fn collect_dir(root: &Path, rel_dir: &Path, out: &mut Vec<PathBuf>) -> io::Result<()> {
    check_backup_path(root, rel_dir)?;
    let full = root.join(rel_dir);
    if !full.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(&full)? {
        let entry = entry?;
        let rel = rel_dir.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_symlink() {
            return Err(io::Error::other(format!(
                "Backup path is a symbolic link: {}",
                rel.display()
            )));
        }
        if ty.is_dir() {
            collect_dir(root, &rel, out)?;
        } else if ty.is_file() {
            out.push(rel);
        }
    }
    Ok(())
}

fn check_backup_path(root: &Path, relative: &Path) -> io::Result<()> {
    use std::os::windows::fs::MetadataExt;
    use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
    // A relative archive path can still traverse a junction on the destination.
    // Check each existing component before reading, replacing or rolling back.
    let mut current = root.to_owned();
    for component in safe_relative(&relative.to_string_lossy())?.components() {
        let Component::Normal(name) = component else {
            return Err(io::Error::other(format!(
                "Invalid backup path: {}",
                relative.display()
            )));
        };
        current.push(name);
        match current.symlink_metadata() {
            Ok(meta) if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 => {
                return Err(io::Error::other(format!(
                    "Backup path is a reparse point: {}",
                    current.display()
                )));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => break,
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

fn safe_relative(raw: &str) -> io::Result<PathBuf> {
    let mut out = PathBuf::new();
    for component in Path::new(raw).components() {
        match component {
            // Windows treats colons as data streams and normalizes terminal
            // spaces and dots, so these names cannot identify unique files.
            Component::Normal(part)
                if !part.to_string_lossy().contains(':')
                    && !part.to_string_lossy().ends_with([' ', '.']) =>
            {
                out.push(part)
            }
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("Unsafe path in backup archive: {raw}"),
                ));
            }
        }
    }
    if out.as_os_str().is_empty() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "Empty backup path",
        ));
    }
    Ok(out)
}

fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a directory junction at PANE_TEST_BACKUP_ROOT/note-attachments"]
    fn attachment_junction_is_rejected_before_backup_or_restore() {
        let root = PathBuf::from(std::env::var_os("PANE_TEST_BACKUP_ROOT").unwrap());
        let source = tempfile::tempdir().unwrap();
        let backup = source.path().join("backup.gz");
        let err = export_backup(&root, &backup, TransferScope::all()).unwrap_err();
        assert!(err.to_string().contains("reparse point"));
        fs::create_dir(source.path().join("note-attachments")).unwrap();
        fs::write(source.path().join("note-attachments/image.png"), b"archive").unwrap();
        export_backup(source.path(), &backup, TransferScope::all()).unwrap();
        let err = prepare_import(&backup).unwrap().apply(&root).unwrap_err();
        assert!(err.to_string().contains("reparse point"));
        assert!(!root.join(RESTORE_JOURNAL).exists());
        assert_eq!(
            fs::read(root.join("note-attachments/image.png")).unwrap(),
            b"original"
        );
    }

    #[test]
    fn backup_paths_reject_windows_aliases_and_streams() {
        for path in [
            "note-attachments/image.png:stream",
            "plugins/name./data",
            "screenshots/../notes.sqlite3",
            "plugins/dir /file",
        ] {
            assert!(safe_relative(path).is_err(), "{path}");
        }
    }

    #[test]
    fn restoring_the_same_unsent_note_twice_preserves_one_note_and_one_revision() {
        let data = tempfile::tempdir().unwrap();
        let path = data.path().join("notes.sqlite3");
        let mut db = crate::notes::open(&path).unwrap();
        crate::notes::track_sync(&db, "space").unwrap();
        crate::notes::save(
            &mut db,
            None,
            &crate::notes::Draft {
                body: "local".into(),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        let revision: String = db
            .query_row("SELECT revision FROM note_sync_pending", [], |row| {
                row.get(0)
            })
            .unwrap();
        drop(db);
        let archive = data.path().join("backup.gz");
        export_backup(data.path(), &archive, TransferScope::all()).unwrap();
        for _ in 0..2 {
            prepare_import(&archive)
                .unwrap()
                .apply(data.path())
                .unwrap();
            let db = crate::notes::open(&path).unwrap();
            assert_eq!(crate::notes::list(&db, false).unwrap().len(), 1);
            assert_eq!(
                db.query_row(
                    "SELECT count(*) FROM note_sync_pending WHERE revision=?1",
                    [&revision],
                    |r| r.get::<_, i64>(0)
                )
                .unwrap(),
                1
            );
            assert_eq!(
                db.query_row("SELECT count(*) FROM note_versions", [], |r| r
                    .get::<_, i64>(0))
                    .unwrap(),
                0
            );
        }
    }

    #[test]
    fn restoring_old_notes_preserves_only_destination_upload_intents() {
        use crate::notes;
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let archive = source.path().join("notes.gz");
        let mut db = notes::open(&source.path().join("notes.sqlite3")).unwrap();
        notes::track_sync(&db, "space").unwrap();
        let id = notes::save(
            &mut db,
            None,
            &notes::Draft {
                body: "old".into(),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        let identity = notes::ensure_sync_id(&db, id, "space").unwrap();
        export_backup(source.path(), &archive, TransferScope::all()).unwrap();
        drop(db);
        prepare_import(&archive)
            .unwrap()
            .apply(destination.path())
            .unwrap();
        let path = destination.path().join("notes.sqlite3");
        let mut db = notes::open(&path).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM note_sync_pending", [], |r| r
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
        notes::track_sync(&db, "space").unwrap();
        notes::save_body(&mut db, id, None, "new", false, None).unwrap();
        let other = notes::save(
            &mut db,
            None,
            &notes::Draft {
                body: "not yet uploaded".into(),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        notes::add_attachment_bytes(destination.path(), &db, other, "png", b"local").unwrap();
        drop(db);
        prepare_import(&archive)
            .unwrap()
            .apply(destination.path())
            .unwrap();
        let db = notes::open(&path).unwrap();
        assert_eq!(notes::ensure_sync_id(&db, id, "space").unwrap(), identity);
        let saved = notes::list(&db, false).unwrap();
        assert_eq!(saved.len(), 2);
        assert_eq!(saved.iter().find(|n| n.id == id).unwrap().draft.body, "new");
        let other = saved.iter().find(|n| n.id != id).unwrap();
        assert_eq!(other.draft.body, "not yet uploaded");
        assert_eq!(
            fs::read(&notes::attachments(&db, other.id).unwrap()[0].path).unwrap(),
            b"local"
        );
        let rows = db
            .prepare("SELECT body FROM note_sync_pending ORDER BY body")
            .unwrap()
            .query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        assert_eq!(rows, ["new", "not yet uploaded"]);
    }

    #[test]
    fn restore_keeps_device_settings_operations() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let path = source.path().join("backup.gz");
        let old = br#"{"theme":"dark","pending_sync":{"old":{"theme":"dark"}}}"#;
        fs::write(source.path().join("host-settings.json"), old).unwrap();
        fs::write(
            destination.path().join("host-settings.json"),
            br#"{"theme":"light","pending_sync":{"current":{"theme":"light"}}}"#,
        )
        .unwrap();
        export_backup(source.path(), &path, TransferScope::all()).unwrap();
        let mut prepared = prepare_import(&path).unwrap();
        for (file, bytes) in &mut prepared.files {
            if file == Path::new("host-settings.json") {
                assert!(!String::from_utf8_lossy(bytes).contains("pending_sync"));
                *bytes = old.to_vec();
            }
        }
        prepared.apply(destination.path()).unwrap();
        let disk: serde_json::Value = serde_json::from_slice(
            &fs::read(destination.path().join("host-settings.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(disk["theme"], "dark");
        assert_eq!(
            disk["pending_sync"],
            serde_json::json!({"current":{"theme":"light"}})
        );
    }

    #[test]
    fn import_rejects_files_outside_the_declared_modules_even_with_valid_hashes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("backup.gz");
        for name in [
            "sync-credentials.bin",
            "sync-contexts/example/sync.sqlite3",
            "plugins/demo/manifest.json",
            "notes.sqlite3",
        ] {
            let archive = BackupArchive {
                format_version: 1,
                created_at: String::new(),
                scope: TransferScope {
                    plugins: false,
                    notes: false,
                    ..TransferScope::all()
                },
                entries: vec![BackupEntry {
                    relative_path: name.into(),
                    sha256: sha256_hex(b"fixture"),
                    data_b64: STANDARD.encode(b"fixture"),
                }],
            };
            let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
            encoder
                .write_all(&serde_json::to_vec(&archive).unwrap())
                .unwrap();
            fs::write(&path, encoder.finish().unwrap()).unwrap();
            assert!(prepare_import(&path).is_err(), "{name}");
        }
    }

    #[test]
    fn legacy_history_names_restore_to_the_active_databases() {
        let source = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let path = source.path().join("backup.gz");
        crate::ocr_history::list(source.path()).unwrap();
        export_backup(source.path(), &path, TransferScope::all()).unwrap();
        let mut archive: BackupArchive =
            serde_json::from_reader(GzDecoder::new(fs::File::open(&path).unwrap())).unwrap();
        for entry in &mut archive.entries {
            if entry.relative_path.as_str() == "ocr.sqlite3" {
                entry.relative_path = entry.relative_path.replace(".sqlite3", "-history.sqlite3");
            }
        }
        let mut zip = GzEncoder::new(fs::File::create(&path).unwrap(), Compression::default());
        serde_json::to_writer(&mut zip, &archive).unwrap();
        zip.finish().unwrap();
        prepare_import(&path).unwrap().apply(target.path()).unwrap();
        assert!(target.path().join("ocr.sqlite3").is_file());
        assert!(!target.path().join("ocr-history.sqlite3").exists());
    }

    #[test]
    fn backup_includes_real_histories_wal_and_portable_attachments() {
        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let mut png = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 3, image::Rgba([1, 2, 3, 255]))
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let recognition = crate::ocr::Recognition {
            image: crate::ocr::preview(png.into_inner()).unwrap(),
            lines: vec![crate::ocr::Line {
                text: "OCR history".into(),
                fragments: Vec::new(),
            }],
            backend: "fixture".into(),
        };
        let ocr_id = crate::ocr_history::archive(source.path(), &recognition).unwrap();
        let notes_path = source.path().join("notes.sqlite3");
        let mut notes = crate::notes::open(&notes_path).unwrap();
        notes
            .execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
            .unwrap();
        let id = crate::notes::save(
            &mut notes,
            None,
            &crate::notes::Draft {
                body: "committed in WAL".into(),
                ..Default::default()
            },
            false,
        )
        .unwrap();
        let attachment =
            crate::notes::add_attachment_bytes(source.path(), &notes, id, "png", b"image").unwrap();
        notes
            .execute(
                "UPDATE note_attachments SET path=?1 WHERE id=?2",
                rusqlite::params![attachment.path.to_string_lossy(), attachment.id],
            )
            .unwrap();
        notes
            .execute_batch("BEGIN IMMEDIATE; UPDATE notes SET body='uncommitted';")
            .unwrap();
        let archive = source.path().join("backup.gz");
        export_backup(source.path(), &archive, TransferScope::all()).unwrap();
        notes.execute_batch("ROLLBACK").unwrap();
        prepare_import(&archive)
            .unwrap()
            .apply(destination.path())
            .unwrap();
        assert_eq!(
            crate::ocr_history::load(destination.path(), ocr_id)
                .unwrap()
                .original
                .text(),
            "OCR history"
        );
        let restored = crate::notes::open(&destination.path().join("notes.sqlite3")).unwrap();
        assert_eq!(
            crate::notes::list(&restored, false).unwrap()[0].draft.body,
            "committed in WAL"
        );
        let attachments = crate::notes::attachments(&restored, id).unwrap();
        assert!(attachments[0].path.starts_with(destination.path()));
        assert_eq!(fs::read(&attachments[0].path).unwrap(), b"image");
        crate::notes::remove_attachment(&restored, id, &attachments[0]).unwrap();
        assert!(attachment.path.exists());
    }

    #[test]
    fn missing_referenced_attachment_keeps_the_previous_backup() {
        let source = tempfile::tempdir().unwrap();
        let mut notes = crate::notes::open(&source.path().join("notes.sqlite3")).unwrap();
        let id =
            crate::notes::save(&mut notes, None, &crate::notes::Draft::default(), false).unwrap();
        let attachment =
            crate::notes::add_attachment_bytes(source.path(), &notes, id, "png", b"image").unwrap();
        fs::remove_file(attachment.path).unwrap();
        let archive = source.path().join("backup.gz");
        fs::write(&archive, b"previous backup").unwrap();
        assert!(export_backup(source.path(), &archive, TransferScope::all()).is_err());
        assert_eq!(fs::read(archive).unwrap(), b"previous backup");
    }

    const INTERRUPTED_RESTORE_DIR: &str = "SPARK233_TEST_INTERRUPTED_RESTORE_DIR";
    const INTERRUPTED_RESTORE_PHASE: &str = "SPARK233_TEST_INTERRUPTED_RESTORE_PHASE";

    #[test]
    #[ignore = "subprocess fixture for forced termination at a restore checkpoint"]
    fn restore_interruption_fixture() {
        let directory = PathBuf::from(std::env::var_os(INTERRUPTED_RESTORE_DIR).unwrap());
        let phase = std::env::var(INTERRUPTED_RESTORE_PHASE).unwrap();
        let files = vec![
            ("host-settings.json".into(), br#"{"theme":"dark"}"#.to_vec()),
            ("folder-jump.json".into(), b"{}".to_vec()),
        ];
        let mut journal = RestoreJournal::begin(&directory, &files).unwrap();
        for (relative, bytes) in files {
            write_restored_file(&directory.join(relative), &bytes).unwrap();
        }
        if phase == "plugin" {
            journal.plugin_settings = Some(BTreeMap::from([(
                "a".repeat(64),
                serde_json::json!("restored"),
            )]));
            journal.persist(&directory).unwrap();
        }
        println!("restore checkpoint reached");
        io::stdout().flush().unwrap();
        loop {
            std::thread::park();
        }
    }

    #[test]
    fn forced_exit_recovers_files_and_plugin_commit_on_next_start() {
        use std::{
            io::{BufRead, BufReader},
            process::{Command, Stdio},
        };
        for phase in ["files", "plugin"] {
            let data = tempfile::tempdir().unwrap();
            let host = data.path().join("host-settings.json");
            let added = data.path().join("folder-jump.json");
            fs::write(&host, br#"{"theme":"light"}"#).unwrap();
            let mut child = Command::new(std::env::current_exe().unwrap())
                .args([
                    "--ignored",
                    "--exact",
                    "data_transfer::tests::restore_interruption_fixture",
                    "--nocapture",
                ])
                .env(INTERRUPTED_RESTORE_DIR, data.path())
                .env(INTERRUPTED_RESTORE_PHASE, phase)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap();
            let prepared = BufReader::new(child.stdout.take().unwrap())
                .lines()
                .map_while(Result::ok)
                .any(|line| line.contains("restore checkpoint reached"));
            if prepared {
                child.kill().unwrap();
            }
            assert!(!child.wait().unwrap().success());
            assert!(
                prepared,
                "restore worker never reached the {phase} checkpoint"
            );
            assert_eq!(fs::read(&host).unwrap(), br#"{"theme":"dark"}"#);
            assert!(added.is_file());
            assert!(import_recovery_pending(data.path()).unwrap());

            assert!(recover_interrupted_import(data.path()).unwrap().is_some());
            assert!(recover_interrupted_import(data.path()).unwrap().is_none());
            assert!(!data.path().join(RESTORE_ORIGINALS).exists());
            if phase == "files" {
                assert_eq!(fs::read(&host).unwrap(), br#"{"theme":"light"}"#);
                assert!(!added.exists());
            } else {
                assert_eq!(fs::read(&host).unwrap(), br#"{"theme":"dark"}"#);
                assert!(added.is_file());
                let store = SyncStore::open(data.path()).unwrap();
                assert_eq!(
                    store
                        .read_plugin_setting(&"a".repeat(64))
                        .unwrap()
                        .as_deref(),
                    Some("\"restored\"")
                );
            }
        }
    }

    #[test]
    fn restore_rolls_back_earlier_files_when_a_destination_is_locked() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;

        let source = tempfile::tempdir().unwrap();
        let destination = tempfile::tempdir().unwrap();
        let host = "host-settings.json";
        let folders = "folder-jump.json";
        fs::write(source.path().join(host), br#"{"theme":"dark"}"#).unwrap();
        fs::write(source.path().join(folders), b"{}").unwrap();
        let archive = source.path().join("backup.gz");
        export_backup(source.path(), &archive, TransferScope::all()).unwrap();
        fs::write(destination.path().join(host), br#"{"theme":"light"}"#).unwrap();
        let target = destination.path().join(folders);
        fs::write(&target, br#"{"enabled":true}"#).unwrap();

        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(&target)
            .unwrap();
        let error = prepare_import(&archive)
            .unwrap()
            .apply(destination.path())
            .unwrap_err();
        assert_eq!(
            error.downcast_ref::<io::Error>().unwrap().kind(),
            io::ErrorKind::PermissionDenied
        );
        assert_eq!(
            fs::read(destination.path().join(host)).unwrap(),
            br#"{"theme":"light"}"#
        );
        assert_eq!(fs::read(&target).unwrap(), br#"{"enabled":true}"#);
        drop(locked);
    }

    #[test]
    fn exports_and_restores_full_and_partial_backups_with_checksums() {
        let src = tempfile::tempdir().unwrap();
        let dst = tempfile::tempdir().unwrap();
        fs::write(
            src.path().join("host-settings.json"),
            b"{\"theme\":\"dark\"}",
        )
        .unwrap();
        let workspace = br#"{"screenshot:fixture":{"x":40.0,"y":72.0,"folded":false}}"#;
        fs::write(src.path().join("card-workspace.json"), workspace).unwrap();
        let revision = src.path().join("screenshots/fixture/original");
        fs::create_dir_all(&revision).unwrap();
        let pixels = image::RgbaImage::from_pixel(2, 3, image::Rgba([25, 50, 100, 255]));
        pixels.save(revision.join("image.png")).unwrap();
        pixels.save(revision.join("source.png")).unwrap();
        fs::write(revision.join("document.json"), b"{}").unwrap();
        assert!(crate::screenshots::history(src.path()).unwrap().is_empty());
        let screenshots =
            rusqlite::Connection::open(src.path().join("screenshots.sqlite3")).unwrap();
        screenshots
            .execute_batch(
                "INSERT INTO screenshots(id, width, height) VALUES ('fixture', 2, 3);
             INSERT INTO pinned_images(id, revision, pinned, x, y, width, height)
             VALUES ('fixture', 'original', 1, 40, 72, 320, 160);",
            )
            .unwrap();
        drop(screenshots);
        let plugin_dir = src.path().join("plugins/demo");
        fs::create_dir_all(&plugin_dir).unwrap();
        let manifest = serde_json::json!({
            "id":"demo", "name":"Backup fixture", "version":"1.0.0",
            "host":">=0.1.0", "entry":"fixture.exe", "runtime":"stdio",
            "extensions":{}, "permissions":["config.read","config.write","sync.settings"],
            "syncSettings":["mode"]
        });
        fs::write(
            plugin_dir.join("manifest.json"),
            serde_json::to_vec(&manifest).unwrap(),
        )
        .unwrap();
        fs::write(plugin_dir.join("fixture.exe"), b"fixture").unwrap();
        let plugin = plugins::list(src.path()).unwrap().remove(0);
        plugin
            .config(src.path(), "mode", Some(&serde_json::json!("compact")))
            .unwrap();
        plugin
            .config(src.path(), "local", Some(&serde_json::json!("device only")))
            .unwrap();
        let plugin_field = plugin.sync_fields().next().unwrap();
        SyncStore::open(src.path())
            .unwrap()
            .enqueue_record(
                "setting",
                "host",
                "general",
                Some("{\"theme\":\"dark\"}"),
                false,
            )
            .unwrap();
        crate::sync::StoredCredentials {
            site_url: "https://sync.example".into(),
            server_url: "https://sync.example".into(),
            space: "fixture".into(),
            device_id: "fixture-device".into(),
            device_name: "Fixture".into(),
            token: "excluded credential fixture".into(),
            key_id: uuid::Uuid::new_v4().to_string(),
            content_key_b64: STANDARD.encode([7u8; 32]),
        }
        .save(src.path())
        .unwrap();
        let archive = src.path().join("backup.pane-backup.gz");
        export_backup(src.path(), &archive, TransferScope::all()).unwrap();
        SyncStore::open(dst.path())
            .unwrap()
            .enqueue_record(
                "setting",
                plugins::SYNC_ENTITY,
                &plugin_field,
                Some("\"stale\""),
                false,
            )
            .unwrap();
        prepare_import(&archive).unwrap().apply(dst.path()).unwrap();
        assert_eq!(
            fs::read_to_string(dst.path().join("host-settings.json")).unwrap(),
            "{\"theme\":\"dark\"}"
        );
        assert_eq!(
            fs::read(dst.path().join("card-workspace.json")).unwrap(),
            workspace
        );
        let restored_image = crate::screenshots::history(dst.path()).unwrap().remove(0);
        assert_eq!(restored_image.id, "fixture");
        assert!(restored_image.editable);
        assert_eq!(image::open(restored_image.path).unwrap().to_rgba8(), pixels);
        let restored_pins = crate::screenshots::pinned(dst.path()).unwrap();
        let (pinned_image, bounds) = &restored_pins[0];
        assert_eq!(pinned_image.id, "fixture");
        let bounds = bounds.unwrap();
        assert_eq!(
            (bounds.x, bounds.y, bounds.width, bounds.height),
            (40, 72, 320, 160)
        );
        let restored = plugins::list(dst.path()).unwrap().remove(0);
        assert_eq!(
            restored.config(dst.path(), "mode", None).unwrap(),
            "compact"
        );
        assert_eq!(
            restored.config(dst.path(), "local", None).unwrap(),
            "device only"
        );
        let store = SyncStore::open(dst.path()).unwrap();
        assert!(store.pending_records().unwrap().is_empty());
        assert!(
            store
                .read_record("setting", "host", "general")
                .unwrap()
                .is_none()
        );
        assert!(!dst.path().join("sync-credentials.bin").exists());
        let partial_scope = TransferScope {
            plugins: false,
            desktop_cards: false,
            screenshots_ocr: false,
            ..TransferScope::all()
        };
        export_backup(src.path(), &archive, partial_scope).unwrap();
        let partial = tempfile::tempdir().unwrap();
        prepare_import(&archive)
            .unwrap()
            .apply(partial.path())
            .unwrap();
        assert!(!partial.path().join("plugins").exists());
        assert!(!partial.path().join("sync.sqlite3").exists());
        assert!(!partial.path().join("card-workspace.json").exists());
        assert!(!partial.path().join("screenshots.sqlite3").exists());
        assert!(!partial.path().join("screenshots").exists());
    }
}
