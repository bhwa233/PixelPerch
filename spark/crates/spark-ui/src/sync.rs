use crate::{
    platform::{credentials, http},
    storage,
    sync_crypto::ContentKey,
};
use base64::{Engine, engine::general_purpose::STANDARD};
use rusqlite::{Connection, OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};
use url::Url;
use uuid::Uuid;

pub const DEFAULT_SITE: &str = "https://own.bhwa233.com";
static SYNC_SESSION: async_lock::Mutex<()> = async_lock::Mutex::new(());
static SYNC_STORAGE: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StoredCredentials {
    pub site_url: String,
    pub server_url: String,
    pub space: String,
    pub device_id: String,
    pub device_name: String,
    pub token: String,
    pub key_id: String,
    pub content_key_b64: String,
}

impl StoredCredentials {
    pub(crate) fn context_id(&self) -> String {
        let identity = serde_json::to_vec(&(
            self.server_url.trim_end_matches('/'),
            &self.space,
            &self.key_id,
            &self.device_id,
        ))
        .expect("credential identity contains only strings");
        Sha256::digest(identity)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

    pub fn content_key(&self) -> crate::storage::Result<ContentKey> {
        let bytes: [u8; 32] = STANDARD
            .decode(&self.content_key_b64)?
            .try_into()
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "Invalid stored sync key"))?;
        Ok(ContentKey {
            space: self.space.clone(),
            key_id: Uuid::parse_str(&self.key_id)?,
            bytes,
        })
    }

    pub fn read(data: &Path) -> crate::storage::Result<Option<Self>> {
        let path = data.join("sync-credentials.bin");
        match fs::read(&path) {
            Ok(enc) => {
                let plain = credentials::unprotect(&enc)?;
                Ok(Some(serde_json::from_slice(&plain)?))
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self, data: &Path) -> crate::storage::Result<()> {
        fs::create_dir_all(data)?;
        let plain = serde_json::to_vec(self)?;
        let enc = credentials::protect(&plain)?;
        storage::write_atomic(&data.join("sync-credentials.bin"), &enc)?;
        Ok(())
    }

    pub fn clear(data: &Path) -> io::Result<()> {
        match fs::remove_file(data.join("sync-credentials.bin")) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OutboxOp {
    pub op_id: String,
    pub kind: String,
    pub entity: String,
    pub field: String,
    pub base_version: i64,
    pub payload_json: Option<String>,
    pub deleted: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClipboardOutboxOp {
    pub op_id: String,
    pub entry_id: String,
    pub copied_at: i64,
    pub is_move: bool,
    pub payload_json: Option<String>,
    pub object_id: Option<String>,
    pub image_path: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RemoteRecord {
    pub kind: String,
    pub entity: String,
    pub field: String,
    pub cipher: Option<String>,
    pub version: i64,
    pub base: i64,
    #[serde(rename = "operationId")]
    pub operation_id: String,
}

#[derive(Deserialize)]
struct RecordPage {
    records: Vec<RemoteRecord>,
    next: i64,
    through: i64,
    more: bool,
}

#[derive(Clone, Debug, Default)]
pub struct SyncReport {
    pub pushed_records: usize,
    pub pushed_clipboard: usize,
    pub pulled_records: usize,
    pub conflicts: usize,
    pub cursor: i64,
}

pub struct SyncStore {
    db: Connection,
    context: String,
    data_directory: PathBuf,
}

impl SyncStore {
    pub(crate) fn context_id(&self) -> &str {
        &self.context
    }

    pub fn open(data: &Path) -> crate::storage::Result<Self> {
        Self::open_context(data, StoredCredentials::read(data)?.as_ref(), true)
    }

    fn open_context(
        data: &Path,
        credentials: Option<&StoredCredentials>,
        adopt_legacy: bool,
    ) -> crate::storage::Result<Self> {
        let _storage = SYNC_STORAGE
            .lock()
            .map_err(|error| io::Error::other(error.to_string()))?;
        fs::create_dir_all(data)?;
        let context = credentials
            .map(StoredCredentials::context_id)
            .unwrap_or_else(|| "local".into());
        let legacy_path = data.join("sync.sqlite3");
        let path = if credentials.is_some() {
            data.join("sync-contexts")
                .join(&context)
                .join("sync.sqlite3")
        } else {
            legacy_path.clone()
        };
        let parent = path.parent().expect("sync database directory");
        fs::create_dir_all(parent)?;
        if adopt_legacy
            && credentials.is_some()
            && !path.try_exists()?
            && legacy_path.try_exists()?
        {
            let legacy = Connection::open(&legacy_path)?;
            legacy.execute_batch(
                "CREATE TABLE IF NOT EXISTS sync_meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);",
            )?;
            // Bind the pre-context database once. Later pairings keep its operations
            // in the original context instead of uploading them to another server.
            legacy.execute(
                "INSERT OR IGNORE INTO sync_meta(key,value) VALUES ('legacy_context',?1)",
                [&context],
            )?;
            let bound: String = legacy.query_row(
                "SELECT value FROM sync_meta WHERE key='legacy_context'",
                [],
                |row| row.get(0),
            )?;
            if bound == context {
                let snapshot = tempfile::NamedTempFile::new_in(parent)?;
                let mut destination = Connection::open(snapshot.path())?;
                if !matches!(
                    rusqlite::backup::Backup::new(&legacy, &mut destination)?.step(-1)?,
                    rusqlite::backup::StepResult::Done
                ) {
                    return Err(io::Error::other("The existing sync database is busy").into());
                }
                drop(destination);
                let notes_path = data.join("notes.sqlite3");
                if notes_path.try_exists()? {
                    let notes = crate::notes::open(&notes_path)?;
                    notes.execute(
                        "INSERT OR IGNORE INTO note_sync_scoped_map(context,note_id,sync_id)
                        SELECT ?1,note_id,sync_id FROM note_sync_map",
                        [&context],
                    )?;
                }
                snapshot.persist(&path)?;
            }
        }
        let db = Connection::open(path)?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS sync_meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS sync_records (
                kind TEXT NOT NULL,
                entity TEXT NOT NULL,
                field TEXT NOT NULL,
                payload_json TEXT,
                version INTEGER NOT NULL DEFAULT 0,
                deleted INTEGER NOT NULL DEFAULT 0,
                updated_at INTEGER NOT NULL,
                PRIMARY KEY (kind, entity, field)
            );
            CREATE TABLE IF NOT EXISTS sync_outbox (
                op_id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                entity TEXT NOT NULL,
                field TEXT NOT NULL,
                base_version INTEGER NOT NULL,
                payload_json TEXT,
                deleted INTEGER NOT NULL DEFAULT 0,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS sync_clipboard_outbox (
                op_id TEXT PRIMARY KEY,
                entry_id TEXT NOT NULL,
                copied_at INTEGER NOT NULL,
                is_move INTEGER NOT NULL DEFAULT 0,
                payload_json TEXT,
                object_id TEXT,
                image_path TEXT,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS sync_conflicts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                kind TEXT NOT NULL,
                entity TEXT NOT NULL,
                field TEXT NOT NULL,
                local_json TEXT,
                remote_json TEXT,
                created_at INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS sync_note_inbox (
                version INTEGER NOT NULL,
                entity TEXT NOT NULL,
                field TEXT NOT NULL,
                payload_json TEXT,
                PRIMARY KEY(version,entity,field)
            );",
        )?;
        // Several compacted deletions can share the same snapshot watermark.
        if db.query_row(
            "SELECT pk FROM pragma_table_info('sync_note_inbox') WHERE name='entity'",
            [],
            |row| row.get::<_, i64>(0),
        )? == 0
        {
            db.execute_batch("BEGIN IMMEDIATE;
                ALTER TABLE sync_note_inbox RENAME TO old_note_inbox;
                CREATE TABLE sync_note_inbox(version INTEGER NOT NULL,entity TEXT NOT NULL,
                    field TEXT NOT NULL,payload_json TEXT,PRIMARY KEY(version,entity,field));
                INSERT INTO sync_note_inbox SELECT version,entity,field,payload_json FROM old_note_inbox;
                DROP TABLE old_note_inbox;
                COMMIT;")?;
        }
        if !db.column_exists(None, "sync_clipboard_outbox", "image_path")? {
            db.execute(
                "ALTER TABLE sync_clipboard_outbox ADD COLUMN image_path TEXT",
                [],
            )?;
        }
        db.execute_batch(
            "BEGIN IMMEDIATE;
            INSERT OR IGNORE INTO sync_note_inbox(version,entity,field,payload_json)
            SELECT version,entity,field,payload_json FROM sync_records r
            WHERE kind='note' AND version>0
              AND NOT EXISTS(SELECT 1 FROM sync_meta WHERE key='note_inbox_initialized')
              AND NOT EXISTS(SELECT 1 FROM sync_outbox o
                  WHERE o.kind=r.kind AND o.entity=r.entity AND o.field=r.field);
            INSERT OR IGNORE INTO sync_meta(key,value) VALUES('note_inbox_initialized','1');
            COMMIT;",
        )?;
        Ok(Self {
            db,
            context,
            data_directory: data.to_owned(),
        })
    }

    pub fn cursor(&self) -> crate::storage::Result<i64> {
        let value: Option<String> = self
            .db
            .query_row("SELECT value FROM sync_meta WHERE key='cursor'", [], |r| {
                r.get(0)
            })
            .optional()?;
        Ok(value.and_then(|v| v.parse::<i64>().ok()).unwrap_or(0))
    }

    /// Commits a local record mutation and its pending upload operation in ONE SQLite transaction.
    pub fn enqueue_record(
        &mut self,
        kind: &str,
        entity: &str,
        field: &str,
        payload_json: Option<&str>,
        deleted: bool,
    ) -> crate::storage::Result<String> {
        let now = chrono::Utc::now().timestamp_millis();
        let tx = self.db.transaction()?;
        let existing: Option<String> = tx
            .query_row(
                "SELECT op_id FROM sync_outbox WHERE kind=?1 AND entity=?2 AND field=?3
             AND payload_json IS ?4 AND deleted=?5",
                params![kind, entity, field, payload_json, i32::from(deleted)],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(existing) = existing {
            return Ok(existing);
        }
        let op_id = Uuid::new_v4().to_string();
        let base_version: i64 = tx
            .query_row(
                "SELECT version FROM sync_records WHERE kind=?1 AND entity=?2 AND field=?3",
                params![kind, entity, field],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or(0);
        tx.execute(
            "INSERT INTO sync_records (kind, entity, field, payload_json, version, deleted, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(kind, entity, field) DO UPDATE SET
               payload_json = excluded.payload_json,
               deleted = excluded.deleted,
               updated_at = excluded.updated_at",
            params![kind, entity, field, payload_json, base_version, i32::from(deleted), now],
        )?;
        // Replace any superseded uncommitted local op for the same slot while preserving base_version.
        let existing_base: Option<i64> = tx
            .query_row(
                "SELECT base_version FROM sync_outbox WHERE kind=?1 AND entity=?2 AND field=?3 LIMIT 1",
                params![kind, entity, field],
                |r| r.get(0),
            )
            .optional()?;
        tx.execute(
            "DELETE FROM sync_outbox WHERE kind=?1 AND entity=?2 AND field=?3",
            params![kind, entity, field],
        )?;
        tx.execute(
            "INSERT INTO sync_outbox (op_id, kind, entity, field, base_version, payload_json, deleted, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                op_id,
                kind,
                entity,
                field,
                existing_base.unwrap_or(base_version),
                payload_json,
                i32::from(deleted),
                now
            ],
        )?;
        tx.commit()?;
        Ok(op_id)
    }

    pub fn enqueue_clipboard(
        &mut self,
        entry_id: &str,
        copied_at: i64,
        is_move: bool,
        payload_json: Option<&str>,
        object_id: Option<&str>,
        image_path: Option<&str>,
    ) -> crate::storage::Result<String> {
        let op_id = Uuid::new_v4().to_string();
        let now = chrono::Utc::now().timestamp_millis();
        self.db.execute(
            "INSERT INTO sync_clipboard_outbox (op_id, entry_id, copied_at, is_move, payload_json, object_id, image_path, created_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            params![
                op_id,
                entry_id,
                copied_at,
                i32::from(is_move),
                payload_json,
                object_id,
                image_path,
                now
            ],
        )?;
        Ok(op_id)
    }

    pub fn pending_records(&self) -> crate::storage::Result<Vec<OutboxOp>> {
        // The Worker accepts recycled/category fields only after note content exists.
        let mut stmt = self.db.prepare(
            "SELECT op_id, kind, entity, field, base_version, payload_json, deleted
             FROM sync_outbox ORDER BY CASE WHEN kind='note' AND field='content' THEN 0 ELSE 1 END,
             created_at ASC,op_id",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(OutboxOp {
                    op_id: r.get(0)?,
                    kind: r.get(1)?,
                    entity: r.get(2)?,
                    field: r.get(3)?,
                    base_version: r.get(4)?,
                    payload_json: r.get(5)?,
                    deleted: r.get::<_, i32>(6)? != 0,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn pending_clipboard(&self) -> crate::storage::Result<Vec<ClipboardOutboxOp>> {
        let mut stmt = self.db.prepare(
            "SELECT op_id, entry_id, copied_at, is_move, payload_json, object_id, image_path
             FROM sync_clipboard_outbox ORDER BY created_at ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ClipboardOutboxOp {
                    op_id: r.get(0)?,
                    entry_id: r.get(1)?,
                    copied_at: r.get(2)?,
                    is_move: r.get::<_, i32>(3)? != 0,
                    payload_json: r.get(4)?,
                    object_id: r.get(5)?,
                    image_path: r.get(6)?,
                })
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        Ok(rows)
    }

    pub fn mark_record_committed(
        &mut self,
        op: &OutboxOp,
        server_version: i64,
    ) -> crate::storage::Result<()> {
        let tx = self.db.transaction()?;
        tx.execute("DELETE FROM sync_outbox WHERE op_id=?1", params![op.op_id])?;
        tx.execute(
            "UPDATE sync_records SET version=?1 WHERE kind=?2 AND entity=?3 AND field=?4",
            params![server_version, op.kind, op.entity, op.field],
        )?;
        tx.execute(
            "UPDATE sync_outbox SET base_version=?1 WHERE kind=?2 AND entity=?3 AND field=?4 AND base_version=?5",
            params![server_version, op.kind, op.entity, op.field, op.base_version],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn record_conflict(&mut self, op: &OutboxOp) -> crate::storage::Result<()> {
        let now = chrono::Utc::now().timestamp_millis();
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO sync_conflicts (kind, entity, field, local_json, remote_json, created_at)
             VALUES (?1, ?2, ?3, ?4, NULL, ?5)",
            params![op.kind, op.entity, op.field, op.payload_json, now],
        )?;
        tx.execute("DELETE FROM sync_outbox WHERE op_id=?1", params![op.op_id])?;
        tx.commit()?;
        Ok(())
    }

    pub fn mark_clipboard_committed(&mut self, op_id: &str) -> crate::storage::Result<()> {
        self.db.execute(
            "DELETE FROM sync_clipboard_outbox WHERE op_id=?1",
            params![op_id],
        )?;
        Ok(())
    }

    /// Stores remote records, pending note applications and the cursor in one transaction.
    pub fn apply_remote_batch(
        &mut self,
        decrypted: &[(String, String, String, Option<String>, i64)],
        next_cursor: i64,
    ) -> crate::storage::Result<()> {
        let now = chrono::Utc::now().timestamp_millis();
        let tx = self.db.transaction()?;
        for (kind, entity, field, payload, version) in decrypted {
            let deleted = payload.is_none();
            tx.execute(
                "INSERT INTO sync_records (kind, entity, field, payload_json, version, deleted, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(kind, entity, field) DO UPDATE SET
                   payload_json = excluded.payload_json,
                   version = excluded.version,
                   deleted = excluded.deleted,
                   updated_at = excluded.updated_at",
                params![kind, entity, field, payload, version, i32::from(deleted), now],
            )?;
            if kind == "note" {
                tx.execute(
                    "INSERT INTO sync_note_inbox(version,entity,field,payload_json)
                     VALUES (?1,?2,?3,?4) ON CONFLICT(version,entity,field) DO NOTHING",
                    params![version, entity, field, payload],
                )?;
            }
        }
        tx.execute(
            "INSERT INTO sync_meta (key, value) VALUES ('cursor', ?1)
             ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![next_cursor.to_string()],
        )?;
        tx.commit()?;
        Ok(())
    }

    fn queue_pending_notes(&mut self, data: &Path, context: &str) -> crate::storage::Result<()> {
        let notes = crate::notes::open(&data.join("notes.sqlite3"))?;
        let pending = notes.prepare(
            "SELECT note_id,revision,title,body,category,deleted FROM note_sync_pending WHERE context=?1",
        )?.query_map([context], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?,
                row.get::<_, String>(2)?, row.get::<_, String>(3)?,
                row.get::<_, String>(4)?, row.get::<_, bool>(5)?))
        })?.collect::<rusqlite::Result<Vec<_>>>()?;
        for (id, revision, title, body, category, deleted) in pending {
            let entity = crate::notes::ensure_sync_id(&notes, id, context)?;
            if notes.query_row(
                "SELECT EXISTS(SELECT 1 FROM note_sync_conflicts WHERE context=?1 AND sync_id=?2)",
                params![context, entity],
                |row| row.get::<_, bool>(0),
            )? {
                continue;
            }
            let payload = json!({"title":title,"body":body,"category":category}).to_string();
            self.enqueue_record("note", &entity, "content", Some(&payload), false)?;
            self.enqueue_record(
                "note",
                &entity,
                "recycled",
                Some(if deleted { "true" } else { "false" }),
                false,
            )?;
            notes.execute(
                "DELETE FROM note_sync_pending WHERE context=?1 AND note_id=?2 AND revision=?3",
                params![context, id, revision],
            )?;
        }
        Ok(())
    }

    fn apply_pending_notes(&mut self, data: &Path, context: &str) -> crate::storage::Result<usize> {
        let pending = self
            .db
            .prepare(
                "SELECT version,entity,field,payload_json FROM sync_note_inbox ORDER BY version",
            )?
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Option<String>>(3)?,
                ))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if pending.is_empty() {
            return Ok(0);
        }
        let mut notes = crate::notes::open(&data.join("notes.sqlite3"))?;
        let mut conflicts = 0;
        for (version, entity, field, payload) in pending {
            let upload_pending: bool = self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_outbox WHERE kind='note' AND entity=?1
                  UNION ALL SELECT 1 FROM sync_conflicts WHERE kind='note' AND entity=?1)",
                [&entity],
                |row| row.get(0),
            )?;
            if crate::notes::apply_sync_record(
                &mut notes,
                &entity,
                &field,
                payload.as_deref(),
                context,
                version,
                upload_pending,
            )? {
                conflicts += 1;
            }
            // The note and its applied version commit together. A crash before this
            // acknowledgement replays the inbox without overwriting a later local edit.
            let tx = self.db.transaction()?;
            // A crash between databases can replay an already saved conflict.
            if notes.query_row(
                "SELECT EXISTS(SELECT 1 FROM note_sync_conflicts WHERE context=?1 AND sync_id=?2 AND version=?3)",
                params![context,entity,version], |row| row.get::<_,bool>(0),
            )? {
                tx.execute("DELETE FROM sync_conflicts WHERE kind='note' AND entity=?1 AND field=?2",
                    params![entity,field])?;
                tx.execute("DELETE FROM sync_outbox WHERE kind='note' AND entity=?1", [&entity])?;
            }
            tx.execute(
                "DELETE FROM sync_note_inbox WHERE version=?1 AND entity=?2 AND field=?3",
                params![version, entity, field],
            )?;
            tx.commit()?;
        }
        Ok(conflicts)
    }

    pub fn read_record(
        &self,
        kind: &str,
        entity: &str,
        field: &str,
    ) -> crate::storage::Result<Option<(Option<String>, i64, bool)>> {
        Ok(self
            .db
            .query_row(
                "SELECT payload_json, version, deleted FROM sync_records WHERE kind=?1 AND entity=?2 AND field=?3",
                params![kind, entity, field],
                |r| Ok((r.get(0)?, r.get(1)?, r.get::<_, i32>(2)? != 0)),
            )
            .optional()?)
    }

    fn queue_pending_host_settings(&mut self, data: &Path) -> crate::storage::Result<()> {
        let bytes = match fs::read(data.join("host-settings.json")) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let settings: Value = serde_json::from_slice(&bytes)?;
        if let Some(pending) = settings["pending_sync"].get(&self.context) {
            let payload = serde_json::to_string(pending)?;
            self.enqueue_record("setting", "host", "general", Some(&payload), false)?;
        }
        Ok(())
    }

    pub(crate) fn read_plugin_setting(
        &self,
        field: &str,
    ) -> crate::storage::Result<Option<String>> {
        Ok(self.db.query_row(
            "SELECT payload_json FROM sync_outbox WHERE kind='setting' AND entity=?1 AND field=?2
             UNION ALL
             SELECT payload_json FROM sync_records WHERE kind='setting' AND entity=?1 AND field=?2
             LIMIT 1",
            params![crate::plugins::SYNC_ENTITY, field],
            |row| row.get(0),
        ).optional()?.flatten())
    }

    pub(crate) fn restore_plugin_settings(
        &mut self,
        settings: BTreeMap<String, Value>,
    ) -> crate::storage::Result<()> {
        let tx = self.db.transaction()?;
        let now = chrono::Utc::now().timestamp_millis();
        for (field, value) in settings {
            let payload = serde_json::to_string(&value)?;
            tx.execute(
                "DELETE FROM sync_outbox WHERE kind='setting' AND entity=?1 AND field=?2",
                params![crate::plugins::SYNC_ENTITY, field],
            )?;
            tx.execute(
                "INSERT INTO sync_records (kind, entity, field, payload_json, deleted, updated_at)
                 VALUES ('setting', ?1, ?2, ?3, 0, ?4)
                 ON CONFLICT(kind, entity, field) DO UPDATE SET
                   payload_json=excluded.payload_json, deleted=0, updated_at=excluded.updated_at",
                params![crate::plugins::SYNC_ENTITY, field, payload, now],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn conflict_count(&self) -> crate::storage::Result<i64> {
        let mut count = self
            .db
            .query_row("SELECT COUNT(*) FROM sync_conflicts", [], |r| {
                r.get::<_, i64>(0)
            })?;
        let path = self.data_directory.join("notes.sqlite3");
        if path.try_exists()? {
            let notes = crate::notes::open(&path)?;
            count += notes.query_row(
                "SELECT count(*) FROM note_sync_conflicts WHERE context=?1",
                [&self.context],
                |row| row.get::<_, i64>(0),
            )?;
        }
        Ok(count)
    }
}

fn sync_address(value: &str) -> crate::storage::Result<String> {
    let mut url = Url::parse(value.trim())?;
    let loopback = match url.host() {
        Some(url::Host::Domain(host)) => host.eq_ignore_ascii_case("localhost"),
        Some(url::Host::Ipv4(host)) => host.is_loopback(),
        Some(url::Host::Ipv6(host)) => host.is_loopback(),
        None => false,
    };
    // Pairing codes, content keys and device tokens require TLS outside local testing.
    if !(url.scheme() == "https" || (url.scheme() == "http" && loopback))
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(io::Error::other("Use an HTTPS sync address or a local HTTP address").into());
    }
    url.set_query(None);
    url.set_fragment(None);
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

pub async fn pair_device(
    data: &Path,
    site: &str,
    code: &str,
    device_name: &str,
) -> crate::storage::Result<StoredCredentials> {
    let _session = SYNC_SESSION.lock().await;
    if StoredCredentials::read(data)?.is_some() {
        // Capture the existing context before replacing its credentials.
        drop(SyncStore::open(data)?);
    }
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct RedeemedDevice {
        endpoint: String,
        space: String,
        id: Uuid,
        token: String,
        key_id: Uuid,
        key: String,
    }

    let site_url = sync_address(site)?;
    let code = code.trim();
    if code.len() != 6 || !code.bytes().all(|byte| byte.is_ascii_digit()) {
        return Err(io::Error::other("Pairing code must contain six digits").into());
    }
    let device_name = device_name.trim();
    let redeem_url = Url::parse(&format!("{site_url}/api/pane/redeem"))?;
    let mut redeem = http::request(
        &redeem_url,
        "POST",
        &[("Content-Type", "application/json")],
        serde_json::to_vec(&json!({
            "code": code,
            "name": device_name,
        }))?,
        None,
    )
    .await?;
    let redeem_bytes = redeem.read_all().await?;
    if !(200..300).contains(&redeem.status) {
        let response = serde_json::from_slice::<Value>(&redeem_bytes).ok();
        let error = response.as_ref().and_then(|body| body["error"].as_str());
        return Err(io::Error::other(match error {
            Some(error) => format!("Pairing failed (HTTP {}): {error}", redeem.status),
            None => format!("Pairing failed (HTTP {})", redeem.status),
        })
        .into());
    }
    let redeemed: RedeemedDevice = serde_json::from_slice(&redeem_bytes)?;
    let creds = StoredCredentials {
        site_url,
        server_url: sync_address(&redeemed.endpoint)?,
        space: redeemed.space,
        device_id: redeemed.id.to_string(),
        device_name: device_name.to_owned(),
        token: redeemed.token,
        key_id: redeemed.key_id.to_string(),
        content_key_b64: redeemed.key,
    };
    creds.content_key()?;
    // A new pairing has no authority over an unbound legacy outbox. Keep it on
    // disk for recovery instead of assigning old operations to a new server.
    drop(SyncStore::open_context(data, Some(&creds), false)?);
    creds.save(data)?;
    Ok(creds)
}

pub async fn revoke_current_device(
    data: &Path,
    creds: &StoredCredentials,
) -> crate::storage::Result<Option<String>> {
    let _session = SYNC_SESSION.lock().await;
    if StoredCredentials::read(data)?
        .as_ref()
        .map(StoredCredentials::context_id)
        != Some(creds.context_id())
    {
        return Err(io::Error::other(
            "The sync pairing changed. Reload settings before revoking this device.",
        )
        .into());
    }
    drop(SyncStore::open_context(data, Some(creds), true)?);
    let url = Url::parse(&format!(
        "{}/v1/device",
        creds.server_url.trim_end_matches('/')
    ))?;
    let auth = format!("Bearer {}", creds.token);
    let response = http::request(
        &url,
        "DELETE",
        &[("Authorization", &auth)],
        Vec::new(),
        None,
    )
    .await;
    let remote_error = match response {
        Ok(response) if (200..300).contains(&response.status) => None,
        Ok(response) => Some(format!("HTTP {}", response.status)),
        Err(error) => Some(error.to_string()),
    };
    StoredCredentials::clear(data)?;
    Ok(remote_error)
}

pub(crate) async fn review_note_conflicts(
    data: &Path,
    context: &str,
    decision: Option<(crate::notes::NoteConflict, crate::notes::ConflictChoice)>,
) -> crate::storage::Result<Vec<crate::notes::NoteConflict>> {
    let _session = SYNC_SESSION.lock().await;
    if StoredCredentials::read(data)?
        .map(|c| c.context_id())
        .as_deref()
        != Some(context)
    {
        return Err(io::Error::other(crate::i18n::tr(
            "配对已变更，请刷新设置",
            "Pairing changed. Refresh settings.",
        ))
        .into());
    }
    let mut store = SyncStore::open(data)?;
    store.apply_pending_notes(data, context)?;
    let mut notes = crate::notes::open(&data.join("notes.sqlite3"))?;
    if let Some((item, choice)) = decision {
        if item.context != context {
            return Err(io::Error::other("Conflict belongs to another pairing").into());
        }
        crate::notes::resolve_conflict(&mut notes, &item, choice)?;
    }
    crate::notes::conflicts(&notes, context)
}

pub async fn sync_once(
    data: &Path,
    creds: &StoredCredentials,
) -> crate::storage::Result<SyncReport> {
    let _session = SYNC_SESSION.lock().await;
    if StoredCredentials::read(data)?
        .as_ref()
        .map(StoredCredentials::context_id)
        != Some(creds.context_id())
    {
        return Err(
            io::Error::other("The sync pairing changed. Reload settings before syncing.").into(),
        );
    }
    let mut store = SyncStore::open_context(data, Some(creds), true)?;
    let context = store.context.clone();
    let recovered_conflicts = store.apply_pending_notes(data, &context)?;
    store.queue_pending_notes(data, &context)?;
    store.queue_pending_host_settings(data)?;
    let key = creds.content_key()?;
    let base = creds.server_url.trim_end_matches('/');
    let auth = format!("Bearer {}", creds.token);
    let mut report = SyncReport {
        conflicts: recovered_conflicts,
        ..Default::default()
    };

    // 1. Push pending record operations with stable op_id for idempotent retry.
    let pending = store.pending_records()?;
    let plugin_fields = if pending
        .iter()
        .any(|op| op.kind == "setting" && op.entity == crate::plugins::SYNC_ENTITY)
    {
        crate::plugins::list(data)?
            .iter()
            .filter(|plugin| plugin.enabled())
            .flat_map(crate::plugins::Plugin::sync_fields)
            .collect::<std::collections::HashSet<_>>()
    } else {
        std::collections::HashSet::new()
    };
    for op in pending {
        if op.kind == "note"
            && store.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM sync_conflicts WHERE kind='note' AND entity=?1)",
                [&op.entity],
                |row| row.get::<_, bool>(0),
            )?
        {
            continue;
        }
        if op.kind == "setting"
            && op.entity == crate::plugins::SYNC_ENTITY
            && !plugin_fields.contains(&op.field)
        {
            continue;
        }
        let cipher = if op.deleted {
            None
        } else {
            let bytes = op.payload_json.as_deref().unwrap_or("").as_bytes();
            let env = key.encrypt(bytes, &op.kind, &op.entity, &op.field)?;
            Some(STANDARD.encode(env))
        };
        let url = Url::parse(&format!("{base}/v1/records"))?;
        let body = serde_json::to_vec(&json!({
            "kind": op.kind,
            "entity": op.entity,
            "field": op.field,
            "id": op.op_id,
            "base": op.base_version,
            "cipher": cipher,
            "delete": op.deleted,
        }))?;
        let mut resp = http::request(
            &url,
            "POST",
            &[
                ("Authorization", &auth),
                ("Content-Type", "application/json"),
            ],
            body,
            None,
        )
        .await?;
        let raw = resp.read_all().await?;
        if (200..300).contains(&resp.status) {
            let parsed: Value = serde_json::from_slice(&raw)?;
            let version = parsed["version"]
                .as_i64()
                .filter(|v| *v > 0)
                .ok_or_else(|| io::Error::other("Invalid record upload receipt"))?;
            // Keep the original operation ID until the matching settings marker
            // is cleared. A failed file write then reuses the server's receipt.
            if op.kind == "setting" && op.entity == "host" && op.field == "general" {
                let _write = crate::settings::SETTINGS_WRITE
                    .lock()
                    .map_err(|error| io::Error::other(error.to_string()))?;
                let path = data.join("host-settings.json");
                match fs::read(&path) {
                    Ok(bytes) => {
                        let mut settings: Value = serde_json::from_slice(&bytes)?;
                        if settings["pending_sync"].get(&context).is_some()
                            && serde_json::to_string(&settings["pending_sync"][&context])?
                                == op.payload_json.as_deref().unwrap_or("")
                        {
                            settings["pending_sync"]
                                .as_object_mut()
                                .expect("pending settings map")
                                .remove(&context);
                            storage::write_atomic(&path, &serde_json::to_vec_pretty(&settings)?)?;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    Err(error) => return Err(error.into()),
                }
            }
            store.mark_record_committed(&op, version)?;
            report.pushed_records += 1;
        } else if resp.status == 409 {
            store.record_conflict(&op)?;
            report.conflicts += 1;
        } else {
            return Err(
                io::Error::other(format!("Record upload failed (HTTP {})", resp.status)).into(),
            );
        }
    }

    // 2. Push pending clipboard entries (uploading encrypted R2 original + thumbnail first if image).
    for op in store.pending_clipboard()? {
        if !op.is_move
            && let Some(object_id) = &op.object_id
        {
            let img_path = op.image_path.as_ref().ok_or_else(|| {
                io::Error::other(format!(
                    "Missing image path for clipboard entry {}",
                    op.entry_id
                ))
            })?;
            let original = fs::read(img_path)?;
            let thumb = build_thumbnail_png(&original)?;
            for (variant, plain_bytes) in [("original", original), ("thumbnail", thumb)] {
                let cipher_bytes = key.encrypt(&plain_bytes, "image", object_id, variant)?;
                let img_url = Url::parse(&format!("{base}/v1/images/{object_id}/{variant}"))?;
                let len_hdr = cipher_bytes.len().to_string();
                let mut put_resp = http::request(
                    &img_url,
                    "PUT",
                    &[
                        ("Authorization", &auth),
                        ("Content-Type", "application/octet-stream"),
                        ("Content-Length", &len_hdr),
                    ],
                    cipher_bytes,
                    None,
                )
                .await?;
                let _ = put_resp.read_all().await?;
                if !(200..300).contains(&put_resp.status) {
                    return Err(io::Error::other(format!(
                        "Clipboard image {variant} upload failed (HTTP {})",
                        put_resp.status
                    ))
                    .into());
                }
            }
        }
        let cipher = if op.is_move {
            None
        } else {
            let bytes = op.payload_json.as_deref().unwrap_or("").as_bytes();
            let env = key.encrypt(bytes, "clipboard", &op.entry_id, "entry")?;
            Some(STANDARD.encode(env))
        };
        let url = Url::parse(&format!("{base}/v1/clipboard"))?;
        let body = serde_json::to_vec(&json!({
            "id": op.op_id,
            "entry": op.entry_id,
            "copiedAt": op.copied_at,
            "move": op.is_move,
            "cipher": cipher,
            "objectId": op.object_id,
        }))?;
        let mut resp = http::request(
            &url,
            "POST",
            &[
                ("Authorization", &auth),
                ("Content-Type", "application/json"),
            ],
            body,
            None,
        )
        .await?;
        let receipt = resp.read_all().await?;
        if (200..300).contains(&resp.status) {
            if serde_json::from_slice::<Value>(&receipt)?["entry"].as_str() != Some(&op.entry_id) {
                return Err(
                    io::Error::other("Clipboard receipt does not match the pending entry").into(),
                );
            }
            store.mark_clipboard_committed(&op.op_id)?;
            report.pushed_clipboard += 1;
        } else {
            return Err(io::Error::other(format!(
                "Clipboard upload failed (HTTP {})",
                resp.status
            ))
            .into());
        }
    }

    // 3. Pull incremental remote records (falling back to snapshot=1 on HTTP 409 snapshot_required).
    let mut cursor = store.cursor()?;
    let mut snapshot = false;
    let mut through = None;
    let mut snapshot_records = Vec::new();
    loop {
        let mut url = Url::parse(&format!("{base}/v1/records?after={cursor}"))?;
        if snapshot {
            url.query_pairs_mut().append_pair("snapshot", "1");
        }
        if let Some(mark) = through {
            url.query_pairs_mut()
                .append_pair("through", &format!("{mark}"));
        }
        let mut resp =
            http::request(&url, "GET", &[("Authorization", &auth)], Vec::new(), None).await?;
        let raw = resp.read_all().await?;
        if resp.status == 409
            && !snapshot
            && serde_json::from_slice::<Value>(&raw)?["error"] == "snapshot_required"
        {
            snapshot = true;
            cursor = 0;
            through = None;
            continue;
        }
        if !(200..300).contains(&resp.status) {
            return Err(
                io::Error::other(format!("Record pull failed (HTTP {})", resp.status)).into(),
            );
        }
        let RecordPage {
            records,
            next,
            through: mark,
            more,
        } = serde_json::from_slice(&raw)?;
        if through.is_some_and(|bound| bound != mark)
            || next < cursor
            || next > mark
            || more != (next < mark)
            || (more && next == cursor)
            || (more && records.last().map(|r| r.version) != Some(next))
            || records
                .iter()
                .any(|r| r.version <= cursor || r.version > next)
            || records
                .windows(2)
                .any(|pair| pair[0].version >= pair[1].version)
        {
            return Err(io::Error::other("Invalid sync page or cursor").into());
        }
        through = Some(mark);
        let mut decrypted = Vec::with_capacity(records.len());
        for rec in &records {
            let plain = match &rec.cipher {
                Some(b64) => {
                    let decode = || -> crate::storage::Result<String> {
                        let bytes = STANDARD.decode(b64)?;
                        Ok(String::from_utf8(key.decrypt(
                            &bytes,
                            &rec.kind,
                            &rec.entity,
                            &rec.field,
                        )?)?)
                    };
                    Some(decode().map_err(|error| {
                        io::Error::other(format!(
                            "Cannot decrypt {}/{}/{} at version {}: {error}",
                            rec.kind, rec.entity, rec.field, rec.version
                        ))
                    })?)
                }
                None => None,
            };
            decrypted.push((
                rec.kind.clone(),
                rec.entity.clone(),
                rec.field.clone(),
                plain,
                rec.version,
            ));
        }
        report.pulled_records += decrypted.len();
        if snapshot {
            snapshot_records.append(&mut decrypted);
            if more {
                cursor = next;
                continue;
            }
            // The Worker pages a mutable materialized table. A row updated above
            // 'through' can disappear from a later page without being deleted.
            if cursor != 0 {
                let check = Url::parse(&format!("{base}/v1/records?after={mark}"))?;
                let mut response =
                    http::request(&check, "GET", &[("Authorization", &auth)], Vec::new(), None)
                        .await?;
                let bytes = response.read_all().await?;
                if response.status != 200
                    || serde_json::from_slice::<RecordPage>(&bytes)?.through != mark
                {
                    return Err(
                        io::Error::other("Snapshot changed during sync. Sync again.").into(),
                    );
                }
            }
            if mark < store.cursor()? {
                return Err(io::Error::other("Snapshot predates the local sync cursor").into());
            }
            let present = snapshot_records
                .iter()
                .filter(|(kind, _, field, _, _)| kind == "note" && field == "content")
                .map(|(_, entity, _, _, _)| entity.clone())
                .collect::<std::collections::HashSet<_>>();
            let mut known = store.db.prepare(
                "SELECT entity FROM sync_records WHERE kind='note' AND field='content'
                 AND deleted=0 AND version>0 AND version<?1",
            )?;
            for entity in known.query_map([mark], |row| row.get::<_, String>(0))? {
                let entity = entity?;
                if !present.contains(&entity) {
                    snapshot_records.push(("note".into(), entity, "content".into(), None, mark));
                }
            }
            drop(known);
            store.apply_remote_batch(&snapshot_records, next)?;
        } else {
            store.apply_remote_batch(&decrypted, next)?;
        }
        report.conflicts += store.apply_pending_notes(data, &context)?;
        cursor = next;
        if !more {
            break;
        }
    }
    report.cursor = cursor;
    Ok(report)
}

fn build_thumbnail_png(bytes: &[u8]) -> crate::storage::Result<Vec<u8>> {
    let img = image::load_from_memory(bytes)?;
    let thumb = img.thumbnail(320, 320);
    let mut out = Vec::new();
    let mut cursor = io::Cursor::new(&mut out);
    thumb.write_to(&mut cursor, image::ImageFormat::Png)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn credentials(server: &str, device: &str) -> StoredCredentials {
        StoredCredentials {
            site_url: server.into(),
            server_url: server.into(),
            space: "same-name".into(),
            device_id: device.into(),
            device_name: device.into(),
            token: "fixture-token".into(),
            key_id: Uuid::new_v4().to_string(),
            content_key_b64: STANDARD.encode([7u8; 32]),
        }
    }

    #[test]
    fn local_note_changes_commit_with_a_context_bound_journal() {
        use crate::notes::{
            self,
            service::{Command, Response},
        };
        let dir = tempfile::tempdir().unwrap();
        let creds = credentials("http://127.0.0.1:1", "device-a");
        creds.save(dir.path()).unwrap();
        // A broken network database must not prevent a durable local save.
        let context_dir = dir.path().join("sync-contexts").join(creds.context_id());
        fs::create_dir_all(context_dir.join("sync.sqlite3")).unwrap();
        let draft = notes::Draft {
            title: "First".into(),
            body: "local".into(),
            category: "Work".into(),
        };
        let Response::Saved(id, _) =
            notes::service::execute(dir.path(), &Command::Save(None, draft, false)).unwrap()
        else {
            panic!("saved note");
        };
        let imported = dir.path().join("import.txt");
        fs::write(&imported, "imported text").unwrap();
        notes::service::execute(dir.path(), &Command::Import(vec![imported])).unwrap();
        notes::service::execute(
            dir.path(),
            &Command::Category("Work".into(), "".into(), false),
        )
        .unwrap();
        notes::service::execute(dir.path(), &Command::Recycle(id, true)).unwrap();
        notes::service::execute(dir.path(), &Command::Recycle(id, false)).unwrap();
        let db = notes::open(&dir.path().join("notes.sqlite3")).unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM note_sync_pending", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            2
        );
        assert!(
            db.query_row(
                "SELECT category FROM note_sync_pending WHERE note_id=?1",
                [id],
                |row| row.get::<_, String>(0)
            )
            .unwrap()
            .is_empty()
        );
        assert!(
            !db.query_row(
                "SELECT deleted FROM note_sync_pending WHERE note_id=?1",
                [id],
                |row| row.get::<_, bool>(0)
            )
            .unwrap()
        );
        fs::remove_dir(context_dir.join("sync.sqlite3")).unwrap();
        let mut store = SyncStore::open(dir.path()).unwrap();
        store
            .queue_pending_notes(dir.path(), &creds.context_id())
            .unwrap();
        let pending = store.pending_records().unwrap();
        assert_eq!(pending.len(), 4);
        assert_eq!(pending[0].field, "content");
        assert_eq!(pending[1].field, "content");
        assert_eq!(
            db.query_row("SELECT count(*) FROM note_sync_pending", [], |row| row
                .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn note_journal_replay_preserves_upload_ids_after_a_transfer_interruption() {
        let dir = tempfile::tempdir().unwrap();
        let creds = credentials("http://127.0.0.1:1", "device");
        creds.save(dir.path()).unwrap();
        let mut notes = crate::notes::open(&dir.path().join("notes.sqlite3")).unwrap();
        crate::notes::track_sync(&notes, &creds.context_id()).unwrap();
        let id = crate::notes::save(
            &mut notes,
            None,
            &crate::notes::Draft {
                title: "Note".into(),
                body: "Original".into(),
                category: String::new(),
            },
            false,
        )
        .unwrap();
        let mut store = SyncStore::open(dir.path()).unwrap();
        store
            .queue_pending_notes(dir.path(), &creds.context_id())
            .unwrap();
        let first = store.pending_records().unwrap();
        assert_eq!(first.len(), 2);
        // Recreate the journal state at a crash between outbox commit and acknowledgement.
        notes.execute(
            "INSERT INTO note_sync_pending(context,note_id,revision,title,body,category,deleted)
             SELECT ?1,id,'interrupted',title,body,category,deleted FROM notes WHERE id=?2",
            params![creds.context_id(), id],
        ).unwrap();
        drop(store);
        let mut store = SyncStore::open(dir.path()).unwrap();
        store
            .queue_pending_notes(dir.path(), &creds.context_id())
            .unwrap();
        let replayed = store.pending_records().unwrap();
        assert_eq!(
            replayed.iter().map(|op| &op.op_id).collect::<Vec<_>>(),
            first.iter().map(|op| &op.op_id).collect::<Vec<_>>()
        );

        crate::notes::save_body(&mut notes, id, None, "New edit", false, None).unwrap();
        store
            .queue_pending_notes(dir.path(), &creds.context_id())
            .unwrap();
        let newer = store.pending_records().unwrap();
        assert_ne!(newer[0].op_id, first[0].op_id);
        assert_eq!(newer[1].op_id, first[1].op_id);
        assert!(newer[0].payload_json.as_ref().unwrap().contains("New edit"));
    }

    #[test]
    fn changing_sync_context_isolates_cursors_outboxes_and_note_identity() {
        let dir = tempfile::tempdir().unwrap();
        let first = credentials("https://first.example/sync", "device-a");
        let second = credentials("https://second.example/sync", "device-b");
        first.save(dir.path()).unwrap();
        let mut old = SyncStore::open(dir.path()).unwrap();
        old.enqueue_record("note", "local", "content", Some("old pending"), false)
            .unwrap();
        old.apply_remote_batch(
            &[(
                "note".into(),
                "same-id".into(),
                "content".into(),
                Some(r#"{"title":"First","body":"A"}"#.into()),
                9,
            )],
            9,
        )
        .unwrap();
        old.apply_pending_notes(dir.path(), &first.context_id())
            .unwrap();
        second.save(dir.path()).unwrap();
        let mut current = SyncStore::open(dir.path()).unwrap();
        assert_eq!(current.cursor().unwrap(), 0);
        assert!(current.pending_records().unwrap().is_empty());
        current
            .apply_remote_batch(
                &[(
                    "note".into(),
                    "same-id".into(),
                    "content".into(),
                    Some(r#"{"title":"Second","body":"B"}"#.into()),
                    1,
                )],
                1,
            )
            .unwrap();
        current
            .apply_pending_notes(dir.path(), &second.context_id())
            .unwrap();
        let notes = crate::notes::open(&dir.path().join("notes.sqlite3")).unwrap();
        assert_eq!(crate::notes::list(&notes, false).unwrap().len(), 2);
        assert_eq!(old.cursor().unwrap(), 9);
        assert_eq!(old.pending_records().unwrap().len(), 1);
        first.save(dir.path()).unwrap();
        assert_eq!(SyncStore::open(dir.path()).unwrap().cursor().unwrap(), 9);
        assert!(futures_lite::future::block_on(sync_once(dir.path(), &second)).is_err());
    }

    #[test]
    fn switching_spaces_keeps_edits_with_their_original_notes() {
        use crate::notes::{
            self,
            service::{Command, Response},
        };
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        let first = credentials("https://first.example", "a");
        let second = credentials("https://second.example", "b");
        first.save(data).unwrap();
        let mut original = SyncStore::open(data).unwrap();
        let mut ids = vec![];
        for title in ["mapped", "awaiting first upload"] {
            let draft = notes::Draft {
                title: title.into(),
                body: "Private".into(),
                category: "old".into(),
            };
            let Response::Saved(id, _) =
                notes::service::execute(data, &Command::Save(None, draft, false)).unwrap()
            else {
                panic!("expected a saved note")
            };
            ids.push(id);
            if title == "mapped" {
                original
                    .queue_pending_notes(data, &first.context_id())
                    .unwrap();
                for op in original.pending_records().unwrap() {
                    original.mark_record_committed(&op, 1).unwrap();
                }
            }
        }
        second.save(data).unwrap();
        let mut other = SyncStore::open(data).unwrap();
        notes::service::execute(
            data,
            &Command::Category("old".into(), "renamed".into(), false),
        )
        .unwrap();
        other
            .queue_pending_notes(data, &second.context_id())
            .unwrap();
        assert!(other.pending_records().unwrap().is_empty());
        let db = notes::open(&data.join("notes.sqlite3")).unwrap();
        let shared = notes::ensure_sync_id(&db, ids[0], &second.context_id()).unwrap();
        let third = credentials("https://third.example", "c");
        third.save(data).unwrap();
        let result = notes::service::execute(data, &Command::Recycle(ids[0], true));
        assert!(matches!(result,Err(error) if error.to_string().contains("Multiple note owners")));
        assert!(notes::list(&db, true).unwrap().is_empty());
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM note_sync_pending WHERE context=?1",
                [third.context_id()],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        second.save(data).unwrap();
        notes::service::execute(data, &Command::Recycle(ids[0], true)).unwrap();
        assert!(
            db.query_row(
                "SELECT deleted FROM note_sync_pending WHERE context=?1 AND note_id=?2",
                params![second.context_id(), ids[0]],
                |row| row.get::<_, bool>(0)
            )
            .unwrap()
        );
        assert!(
            !db.query_row(
                "SELECT deleted FROM note_sync_pending WHERE context=?1 AND note_id=?2",
                params![first.context_id(), ids[0]],
                |row| row.get::<_, bool>(0)
            )
            .unwrap()
        );
        notes::service::execute(data, &Command::Recycle(ids[0], false)).unwrap();
        other
            .queue_pending_notes(data, &second.context_id())
            .unwrap();
        for op in other.pending_records().unwrap() {
            other.mark_record_committed(&op, 4).unwrap();
        }
        other
            .apply_remote_batch(&[("note".into(), shared, "content".into(), None, 5)], 5)
            .unwrap();
        other
            .apply_pending_notes(data, &second.context_id())
            .unwrap();
        assert_eq!(notes::list(&db, false).unwrap().len(), 2);
        first.save(data).unwrap();
        original
            .queue_pending_notes(data, &first.context_id())
            .unwrap();
        let ops = original.pending_records().unwrap();
        assert_eq!(ops.len(), 4);
        assert!(
            ops.iter().filter(|op| op.field == "content").all(|op| op
                .payload_json
                .as_ref()
                .unwrap()
                .contains("renamed"))
        );
    }

    #[test]
    fn restore_preserves_inactive_outbox_and_unresolved_note_conflicts() {
        use crate::{
            data_transfer::{self, TransferScope},
            notes,
        };
        let directory = tempfile::tempdir().unwrap();
        let data = directory.path();
        let creds = credentials("https://original.example", "device");
        creds.save(data).unwrap();
        let context = creds.context_id();
        let mut store = SyncStore::open(data).unwrap();
        let mut db = notes::open(&data.join("notes.sqlite3")).unwrap();
        let archive = data.join("before.gz");
        data_transfer::export_backup(data, &archive, TransferScope::all()).unwrap();
        notes::track_sync(&db, &context).unwrap();
        for body in ["queued", "conflicting"] {
            notes::save(
                &mut db,
                None,
                &notes::Draft {
                    body: body.into(),
                    ..Default::default()
                },
                false,
            )
            .unwrap();
        }
        store.queue_pending_notes(data, &context).unwrap();
        let conflict = store
            .pending_records()
            .unwrap()
            .into_iter()
            .find(|op| {
                op.payload_json
                    .as_ref()
                    .is_some_and(|json| json.contains("conflicting"))
            })
            .unwrap();
        store.record_conflict(&conflict).unwrap();
        store
            .apply_remote_batch(
                &[(
                    "note".into(),
                    conflict.entity,
                    "content".into(),
                    Some(r#"{"title":"peer","body":"remote"}"#.into()),
                    8,
                )],
                8,
            )
            .unwrap();
        store.apply_pending_notes(data, &context).unwrap();
        let pending = store.pending_records().unwrap();
        assert_eq!(pending.len(), 2);
        drop(db);
        drop(store);
        credentials("https://other.example", "other")
            .save(data)
            .unwrap();
        data_transfer::prepare_import(&archive)
            .unwrap()
            .apply(data)
            .unwrap();
        assert!(
            SyncStore::open(data)
                .unwrap()
                .pending_records()
                .unwrap()
                .is_empty()
        );
        creds.save(data).unwrap();
        let store = SyncStore::open(data).unwrap();
        let restored = store.pending_records().unwrap();
        assert_eq!(restored.len(), pending.len());
        assert_eq!(restored[0].op_id, pending[0].op_id);
        let db = notes::open(&data.join("notes.sqlite3")).unwrap();
        assert_eq!(notes::list(&db, false).unwrap().len(), 2);
        let conflicts = notes::conflicts(&db, &context).unwrap();
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].local.body, "conflicting");
        assert_eq!(conflicts[0].remote.as_ref().unwrap().body, "remote");
    }

    #[test]
    fn receipt_for_an_old_upload_preserves_the_newer_pending_operation() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SyncStore::open(dir.path()).unwrap();
        store
            .enqueue_record("note", "entity", "content", Some("old"), false)
            .unwrap();
        let sent = store.pending_records().unwrap().remove(0);
        let next = store
            .enqueue_record("note", "entity", "content", Some("new"), false)
            .unwrap();
        store.mark_record_committed(&sent, 7).unwrap();
        let pending = store.pending_records().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].op_id, next);
        assert_eq!(pending[0].base_version, 7);
        assert_eq!(pending[0].payload_json.as_deref(), Some("new"));
    }

    #[test]
    fn legacy_sync_database_is_adopted_by_only_one_context() {
        let dir = tempfile::tempdir().unwrap();
        let mut legacy = SyncStore::open(dir.path()).unwrap();
        legacy
            .enqueue_record("note", "entity", "content", Some("not uploaded"), false)
            .unwrap();
        drop(legacy);
        let first = credentials("https://first.example", "first");
        first.save(dir.path()).unwrap();
        let migrated = SyncStore::open(dir.path()).unwrap();
        assert_eq!(migrated.pending_records().unwrap().len(), 1);
        let second = credentials("https://second.example", "second");
        second.save(dir.path()).unwrap();
        assert!(
            SyncStore::open(dir.path())
                .unwrap()
                .pending_records()
                .unwrap()
                .is_empty()
        );
        assert_eq!(migrated.pending_records().unwrap().len(), 1);
    }

    #[test]
    fn migration_recovers_an_old_received_note_that_never_reached_the_business_database() {
        let dir = tempfile::tempdir().unwrap();
        let legacy = SyncStore::open(dir.path()).unwrap();
        legacy
            .db
            .execute(
                "INSERT INTO sync_records(kind,entity,field,payload_json,version,updated_at)
            VALUES ('note','remote','content',?1,5,0)",
                [r#"{"title":"Recovered","body":"previously skipped"}"#],
            )
            .unwrap();
        legacy
            .db
            .execute(
                "DELETE FROM sync_meta WHERE key='note_inbox_initialized'",
                [],
            )
            .unwrap();
        drop(legacy);
        let creds = credentials("https://original.example", "device");
        creds.save(dir.path()).unwrap();
        let mut store = SyncStore::open(dir.path()).unwrap();
        store
            .apply_pending_notes(dir.path(), &creds.context_id())
            .unwrap();
        let db = crate::notes::open(&dir.path().join("notes.sqlite3")).unwrap();
        assert_eq!(
            crate::notes::list(&db, false).unwrap()[0].draft.body,
            "previously skipped"
        );
    }

    #[test]
    fn settings_save_durably_records_the_pairing_and_upload_payload() {
        let dir = tempfile::tempdir().unwrap();
        let creds = credentials("https://original.example", "device");
        creds.save(dir.path()).unwrap();
        let settings = crate::settings::HostSettings::default();
        settings.save(dir.path()).unwrap();
        let disk: Value =
            serde_json::from_slice(&fs::read(dir.path().join("host-settings.json")).unwrap())
                .unwrap();
        assert_eq!(
            disk["pending_sync"][creds.context_id()],
            settings.sync_allowlist()
        );
        settings.save_with_sync(dir.path(), false).unwrap();
        let disk: Value =
            serde_json::from_slice(&fs::read(dir.path().join("host-settings.json")).unwrap())
                .unwrap();
        assert_eq!(
            disk["pending_sync"][creds.context_id()],
            settings.sync_allowlist()
        );
    }

    #[test]
    fn settings_upload_replays_a_marker_left_after_commit_without_replacing_pending_ids() {
        let dir = tempfile::tempdir().unwrap();
        let creds = credentials("https://original.example", "device");
        creds.save(dir.path()).unwrap();
        let mut settings = crate::settings::HostSettings::default();
        settings.save(dir.path()).unwrap();
        let mut store = SyncStore::open(dir.path()).unwrap();
        store.queue_pending_host_settings(dir.path()).unwrap();
        let first = store.pending_records().unwrap().remove(0);
        store.queue_pending_host_settings(dir.path()).unwrap();
        assert_eq!(store.pending_records().unwrap()[0].op_id, first.op_id);

        // The upload commits, but the process exits before clearing pending_sync.
        store.mark_record_committed(&first, 7).unwrap();
        drop(store);
        let mut store = SyncStore::open(dir.path()).unwrap();
        store.queue_pending_host_settings(dir.path()).unwrap();
        let replay = store.pending_records().unwrap().remove(0);
        assert_ne!(replay.op_id, first.op_id);
        assert_eq!(replay.payload_json, first.payload_json);
        assert_eq!(replay.base_version, 7);

        settings.set_module_enabled(crate::settings::ModuleId::Screenshots, false);
        settings.save(dir.path()).unwrap();
        store.queue_pending_host_settings(dir.path()).unwrap();
        let newer = store.pending_records().unwrap().remove(0);
        assert_ne!(newer.op_id, replay.op_id);
        assert_ne!(newer.payload_json, replay.payload_json);
        store.mark_record_committed(&replay, 8).unwrap();
        store.queue_pending_host_settings(dir.path()).unwrap();
        let retained = store.pending_records().unwrap().remove(0);
        assert_eq!(retained.op_id, newer.op_id);
        assert_eq!(retained.base_version, 8);
    }

    #[test]
    fn received_notes_survive_failed_application_and_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SyncStore::open(dir.path()).unwrap();
        let record = (
            "note".into(),
            "remote".into(),
            "content".into(),
            Some(r#"{"title":"Remote","body":"saved","category":"Work"}"#.into()),
            1,
        );
        store.apply_remote_batch(&[record], 1).unwrap();
        let notes_path = dir.path().join("notes.sqlite3");
        fs::create_dir(&notes_path).unwrap();
        assert!(store.apply_pending_notes(dir.path(), "test").is_err());
        assert_eq!(store.cursor().unwrap(), 1);
        drop(store);
        fs::remove_dir(&notes_path).unwrap();
        let mut store = SyncStore::open(dir.path()).unwrap();
        store.apply_pending_notes(dir.path(), "test").unwrap();
        let db = crate::notes::open(&notes_path).unwrap();
        let notes = crate::notes::list(&db, false).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].draft.body, "saved");
        assert_eq!(
            store
                .db
                .query_row("SELECT count(*) FROM sync_note_inbox", [], |row| row
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }

    #[test]
    fn replay_after_note_commit_preserves_newer_local_edits() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SyncStore::open(dir.path()).unwrap();
        let payload = r#"{"title":"Remote","body":"old","category":"Work"}"#;
        store
            .apply_remote_batch(
                &[(
                    "note".into(),
                    "remote".into(),
                    "content".into(),
                    Some(payload.into()),
                    1,
                )],
                1,
            )
            .unwrap();
        let mut db = crate::notes::open(&dir.path().join("notes.sqlite3")).unwrap();
        crate::notes::apply_sync_record(
            &mut db,
            "remote",
            "content",
            Some(payload),
            "test",
            1,
            false,
        )
        .unwrap();
        let id = crate::notes::list(&db, false).unwrap()[0].id;
        crate::notes::save_body(&mut db, id, None, "new local edit", false, None).unwrap();
        store.apply_pending_notes(dir.path(), "test").unwrap();
        assert_eq!(
            crate::notes::list(&db, false).unwrap()[0].draft.body,
            "new local edit"
        );
        store
            .apply_remote_batch(
                &[(
                    "note".into(),
                    "remote".into(),
                    "content".into(),
                    Some(r#"{"title":"Remote","body":"new remote","category":""}"#.into()),
                    2,
                )],
                2,
            )
            .unwrap();
        store.apply_pending_notes(dir.path(), "test").unwrap();
        assert!(
            crate::notes::list(&db, false).unwrap()[0]
                .draft
                .category
                .is_empty()
        );
    }

    #[test]
    fn remote_note_preserves_concurrent_local_changes_as_a_conflict() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SyncStore::open(dir.path()).unwrap();
        store
            .apply_remote_batch(
                &[(
                    "note".into(),
                    "remote".into(),
                    "content".into(),
                    Some(r#"{"title":"Note","body":"first"}"#.into()),
                    1,
                )],
                1,
            )
            .unwrap();
        store.apply_pending_notes(dir.path(), "test").unwrap();
        let mut notes = crate::notes::open(&dir.path().join("notes.sqlite3")).unwrap();
        crate::notes::track_sync(&notes, "test").unwrap();
        let id = crate::notes::list(&notes, false).unwrap()[0].id;
        crate::notes::save_body(&mut notes, id, None, "new local edit", false, None).unwrap();
        store
            .apply_remote_batch(
                &[(
                    "note".into(),
                    "remote".into(),
                    "content".into(),
                    Some(r#"{"title":"Note","body":"new remote edit"}"#.into()),
                    2,
                )],
                2,
            )
            .unwrap();
        assert_eq!(store.apply_pending_notes(dir.path(), "test").unwrap(), 1);
        assert_eq!(
            crate::notes::list(&notes, false).unwrap()[0].draft.body,
            "new local edit"
        );
        let (local, remote): (String, String) = notes
            .query_row(
                "SELECT local_json,remote_json FROM note_sync_conflicts",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert!(local.contains("new local edit"));
        assert!(remote.contains("new remote edit"));
        assert_eq!(store.apply_pending_notes(dir.path(), "test").unwrap(), 0);
    }

    #[test]
    fn rejected_note_upload_preserves_both_versions_until_a_current_choice() {
        use crate::notes::{self, ConflictChoice};
        use futures_lite::future::block_on;
        for choice in [
            ConflictChoice::Local,
            ConflictChoice::Remote,
            ConflictChoice::Both,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let data = dir.path();
            let creds = credentials("https://fixture.example", "device");
            creds.save(data).unwrap();
            let context = creds.context_id();
            let mut store = SyncStore::open(data).unwrap();
            let mut db = notes::open(&data.join("notes.sqlite3")).unwrap();
            notes::track_sync(&db, &context).unwrap();
            let id = notes::save(
                &mut db,
                None,
                &notes::Draft {
                    title: "Title".into(),
                    body: "Local".into(),
                    category: "Work".into(),
                },
                false,
            )
            .unwrap();
            store.queue_pending_notes(data, &context).unwrap();
            let op = store.pending_records().unwrap().remove(0);
            store.record_conflict(&op).unwrap();
            store
                .apply_remote_batch(
                    &[(
                        "note".into(),
                        op.entity.clone(),
                        "content".into(),
                        Some(r#"{"title":"Title","body":"Remote","category":""}"#.into()),
                        9,
                    )],
                    9,
                )
                .unwrap();
            drop(store);
            let item = block_on(review_note_conflicts(data, &context, None))
                .unwrap()
                .remove(0);
            assert_eq!(item.local.body, "Local");
            assert_eq!(item.remote.as_ref().unwrap().body, "Remote");
            let mut store = SyncStore::open(data).unwrap();
            assert_eq!(store.conflict_count().unwrap(), 1);
            notes::save_body(&mut db, id, None, "Latest", false, None).unwrap();
            store.queue_pending_notes(data, &context).unwrap();
            assert!(store.pending_records().unwrap().is_empty());
            assert!(block_on(review_note_conflicts(data, &context, Some((item, choice)))).is_err());
            let current = block_on(review_note_conflicts(data, &context, None))
                .unwrap()
                .remove(0);
            credentials("https://other.example", "device")
                .save(data)
                .unwrap();
            assert!(
                block_on(review_note_conflicts(
                    data,
                    &context,
                    Some((current.clone(), choice))
                ))
                .is_err()
            );
            creds.save(data).unwrap();
            assert!(
                block_on(review_note_conflicts(
                    data,
                    &context,
                    Some((current.clone(), choice))
                ))
                .unwrap()
                .is_empty()
            );
            assert!(
                block_on(review_note_conflicts(
                    data,
                    &context,
                    Some((current, choice))
                ))
                .is_err()
            );
            store.queue_pending_notes(data, &context).unwrap();
            let queued = store.pending_records().unwrap();
            let all = notes::list(&db, false).unwrap();
            let original = all.iter().find(|n| n.id == id).unwrap();
            match choice {
                ConflictChoice::Local => {
                    assert_eq!(original.draft.body, "Latest");
                    assert_eq!(queued[0].base_version, 9);
                    assert_eq!(queued[0].entity, op.entity);
                }
                ConflictChoice::Remote => {
                    assert_eq!(original.draft.body, "Remote");
                    assert!(queued.is_empty());
                    assert_eq!(notes::versions(&db, id).unwrap()[0].body, "Latest");
                }
                ConflictChoice::Both => {
                    assert_eq!(original.draft.body, "Remote");
                    assert_eq!(all.len(), 2);
                    assert!(all.iter().any(|n| n.draft.body == "Latest"));
                    assert_ne!(queued[0].entity, op.entity);
                    assert_eq!(queued[0].base_version, 0);
                }
            }
        }
    }

    #[test]
    fn sqlite_outbox_commits_and_recovers_cursor_and_conflicts_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = SyncStore::open(dir.path()).unwrap();
        assert_eq!(store.cursor().unwrap(), 0);

        let op1 = store
            .enqueue_record(
                "note",
                "11111111-1111-1111-1111-111111111111",
                "content",
                Some("{\"body\":\"v1\"}"),
                false,
            )
            .unwrap();
        let pending = store.pending_records().unwrap();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].op_id, op1);

        // Simulate disconnect before ack: reopening still has the exact same op_id for idempotent replay.
        drop(store);
        let mut store = SyncStore::open(dir.path()).unwrap();
        let pending = store.pending_records().unwrap();
        assert_eq!(pending[0].op_id, op1);

        store.mark_record_committed(&pending[0], 5).unwrap();
        assert!(store.pending_records().unwrap().is_empty());

        // Apply remote batch + cursor advance atomically.
        store
            .apply_remote_batch(
                &[(
                    "note".to_owned(),
                    "11111111-1111-1111-1111-111111111111".to_owned(),
                    "content".to_owned(),
                    Some("{\"body\":\"remote\"}".to_owned()),
                    6,
                )],
                6,
            )
            .unwrap();
        assert_eq!(store.cursor().unwrap(), 6);
        let rec = store
            .read_record("note", "11111111-1111-1111-1111-111111111111", "content")
            .unwrap()
            .unwrap();
        assert_eq!(rec.1, 6);
        assert!(!rec.2);

        // Conflict copy creation.
        let _ = store
            .enqueue_record(
                "note",
                "11111111-1111-1111-1111-111111111111",
                "content",
                Some("{\"body\":\"conflict\"}"),
                false,
            )
            .unwrap();
        let op = store.pending_records().unwrap().remove(0);
        store.record_conflict(&op).unwrap();
        assert_eq!(store.conflict_count().unwrap(), 1);
    }

    #[test]
    fn snapshot_requires_all_pages_before_reconciling_compacted_deletions() {
        use std::io::{BufRead, BufReader, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let creds = credentials(
            &format!("http://{}", listener.local_addr().unwrap()),
            "fixture",
        );
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path();
        creds.save(data).unwrap();
        let mut store = SyncStore::open(data).unwrap();
        for (version, entity) in [(1, "gone-a"), (2, "gone-b"), (3, "retained")] {
            store
                .apply_remote_batch(
                    &[(
                        "note".into(),
                        entity.into(),
                        "content".into(),
                        Some(json!({"title":entity,"body":"old"}).to_string()),
                        version,
                    )],
                    version,
                )
                .unwrap();
        }
        store
            .apply_pending_notes(data, &creds.context_id())
            .unwrap();
        let key = creds.content_key().unwrap();
        let cipher = STANDARD.encode(
            key.encrypt(
                br#"{"title":"retained","body":"updated"}"#,
                "note",
                "retained",
                "content",
            )
            .unwrap(),
        );
        let first = json!({"records":[{"kind":"note","entity":"retained","field":"content",
            "version":7,"cipher":cipher,"base":3,"operationId":"fixture"}],"next":7,"through":9,"more":true});
        let last = json!({"records":[],"next":9,"through":9,"more":false});
        let server = std::thread::spawn(move || {
            for (query, status, body) in [
                ("after=3", 409, json!({"error":"snapshot_required"})),
                ("after=0&snapshot=1", 200, first.clone()),
                ("after=7&snapshot=1&through=9", 500, json!({})),
                ("after=3", 409, json!({"error":"snapshot_required"})),
                ("after=0&snapshot=1", 200, first),
                ("after=7&snapshot=1&through=9", 200, last.clone()),
                ("after=9", 200, last),
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                assert!(
                    line.starts_with(&format!("GET /v1/records?{query} ")),
                    "{line}"
                );
                for header in reader.lines() {
                    if header.unwrap().is_empty() {
                        break;
                    }
                }
                let body = body.to_string();
                write!(
                    stream,
                    "HTTP/1.1 {status} OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                )
                .unwrap();
            }
        });
        let db = crate::notes::open(&data.join("notes.sqlite3")).unwrap();
        assert!(futures_lite::future::block_on(sync_once(data, &creds)).is_err());
        assert_eq!(store.cursor().unwrap(), 3);
        assert_eq!(crate::notes::list(&db, false).unwrap().len(), 3);
        let report = futures_lite::future::block_on(sync_once(data, &creds)).unwrap();
        server.join().unwrap();
        assert_eq!(report.cursor, 9);
        let notes = crate::notes::list(&db, false).unwrap();
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].draft.body, "updated");
        for entity in ["gone-a", "gone-b"] {
            assert_eq!(
                store.read_record("note", entity, "content").unwrap(),
                Some((None, 9, true))
            );
        }
    }

    #[test]
    fn loopback_sync_pairs_pushes_pulls_and_revokes_end_to_end() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::{Arc, Mutex};

        let key = ContentKey::generate("pane").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        fs::write(source.path().join("fixture.exe"), b"fixture").unwrap();
        fs::write(
            source.path().join("manifest.json"),
            serde_json::to_vec(&json!({
                "id":"fixture-42", "name":"Settings fixture", "version":"1.0.0",
                "host":">=0.1.0", "entry":"fixture.exe", "runtime":"stdio",
                "extensions":{}, "permissions":["config.read","config.write","sync.settings"],
                "syncSettings":["view-mode"]
            }))
            .unwrap(),
        )
        .unwrap();
        crate::plugins::install(dir.path(), source.path()).unwrap();
        let plugin = crate::plugins::list(dir.path()).unwrap().remove(0);
        crate::plugins::enable(&plugin, true).unwrap();
        let plugin = crate::plugins::list(dir.path()).unwrap().remove(0);
        let plugin_field = plugin.sync_fields().next().unwrap();
        plugin
            .config(dir.path(), "privateToken", Some(&json!("local-fixture")))
            .unwrap();
        let source_manifest = source.path().join("manifest.json");
        let mut manifest: Value =
            serde_json::from_slice(&fs::read(&source_manifest).unwrap()).unwrap();
        manifest["id"] = json!("disabled-fixture");
        fs::write(&source_manifest, serde_json::to_vec(&manifest).unwrap()).unwrap();
        crate::plugins::install(dir.path(), source.path()).unwrap();
        let disabled = crate::plugins::list(dir.path())
            .unwrap()
            .into_iter()
            .find(|plugin| plugin.manifest.id == "disabled-fixture")
            .unwrap();
        crate::plugins::enable(&disabled, true).unwrap();
        disabled
            .config(dir.path(), "view-mode", Some(&json!("hold-offline")))
            .unwrap();
        crate::plugins::enable(&disabled, false).unwrap();
        let remote_plugin_cipher = STANDARD.encode(
            key.encrypt(
                b"\"peer-mode\"",
                "setting",
                crate::plugins::SYNC_ENTITY,
                &plugin_field,
            )
            .unwrap(),
        );
        let pairing_key = STANDARD.encode(key.bytes);
        let key_id = key.key_id;
        let remote_note_id = "22222222-2222-2222-2222-222222222222";
        let remote_cipher = STANDARD.encode(
            key.encrypt(
                b"{\"body\":\"from-peer\"}",
                "note",
                remote_note_id,
                "content",
            )
            .unwrap(),
        );
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let seen_paths = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_clone = seen_paths.clone();

        let server = std::thread::spawn(move || {
            let mut interrupted_id = None;
            let mut clipboard_id = None;
            for request in 0..12 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req = Vec::new();
                let content_offset = loop {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap();
                    assert!(n > 0);
                    req.extend_from_slice(&buf[..n]);
                    if let Some(offset) = req.windows(4).position(|part| part == b"\r\n\r\n") {
                        break offset + 4;
                    }
                };
                let headers = String::from_utf8_lossy(&req[..content_offset]);
                let first = headers.lines().next().unwrap_or("");
                let mut start = first.split_whitespace();
                let method = start.next().unwrap_or("").to_owned();
                let path = start.next().unwrap_or("").to_owned();
                let content_length = headers
                    .lines()
                    .filter_map(|line| line.split_once(':'))
                    .find_map(|(header, value)| {
                        header
                            .eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse::<usize>().unwrap())
                    })
                    .unwrap_or(0);
                if req.len() < content_offset + content_length {
                    let mut remaining = vec![0u8; content_offset + content_length - req.len()];
                    stream.read_exact(&mut remaining).unwrap();
                    req.extend_from_slice(&remaining);
                }
                seen_clone.lock().unwrap().push(format!("{method} {path}"));

                let (status, body) = match (method.as_str(), path.as_str()) {
                    ("POST", "/api/pane/redeem") => (
                        200,
                        json!({
                            "id": "33333333-3333-3333-3333-333333333333",
                            "token": "a".repeat(43),
                            "endpoint": format!("http://{addr}"),
                            "space": "pane",
                            "keyId": key_id,
                            "key": pairing_key,
                        })
                        .to_string(),
                    ),
                    ("POST", "/v1/records") => {
                        let payload: Value =
                            serde_json::from_slice(&req[content_offset..]).unwrap();
                        if request == 1 {
                            // Accept the first operation, then lose its receipt on the wire.
                            interrupted_id = Some(payload["id"].clone());
                            stream.write_all(
                                b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\nConnection: close\r\n\r\n{",
                            ).unwrap();
                            continue;
                        }
                        if request == 2 {
                            assert_eq!(interrupted_id.as_ref(), Some(&payload["id"]));
                        }
                        let entity = payload["entity"].as_str().unwrap();
                        let field = payload["field"].as_str().unwrap();
                        if entity == crate::plugins::SYNC_ENTITY {
                            assert_eq!(field, plugin_field);
                            assert!(field.bytes().all(|byte| byte.is_ascii_alphabetic()));
                            let cipher = STANDARD
                                .decode(payload["cipher"].as_str().unwrap())
                                .unwrap();
                            let plain = key.decrypt(&cipher, "setting", entity, field).unwrap();
                            assert_eq!(plain, b"\"local-mode\"");
                        } else {
                            assert_eq!(entity, "host");
                        }
                        (200, json!({ "version": 1 }).to_string())
                    }
                    ("PUT", p) if p.starts_with("/v1/images/") => {
                        (200, json!({ "written": true }).to_string())
                    }
                    ("POST", "/v1/clipboard") => {
                        let payload: Value =
                            serde_json::from_slice(&req[content_offset..]).unwrap();
                        if let Some(id) = &clipboard_id {
                            assert_eq!(id, &payload["id"]);
                            (200, json!({ "entry": payload["entry"] }).to_string())
                        } else {
                            clipboard_id = Some(payload["id"].clone());
                            (409, json!({"error":"image_incomplete"}).to_string())
                        }
                    }
                    ("GET", p) if p.starts_with("/v1/records") => (
                        200,
                        json!({
                            "records": [{
                                "kind": "note",
                                "entity": remote_note_id,
                                "field": "content",
                                "cipher": remote_cipher,
                                "version": 2,
                                "base": 0,
                                "operationId": "55555555-5555-5555-5555-555555555555"
                            }, {
                                "kind": "setting",
                                "entity": crate::plugins::SYNC_ENTITY,
                                "field": plugin_field,
                                "cipher": remote_plugin_cipher,
                                "version": 3,
                                "base": 1,
                                "operationId": "77777777-7777-7777-7777-777777777777"
                            }],
                            "next": 3,
                            "through": 3,
                            "more": false
                        })
                        .to_string(),
                    ),
                    ("DELETE", "/v1/device") => (200, json!({ "revoked": true }).to_string()),
                    _ => (404, json!({ "error": "not_found" }).to_string()),
                };
                let resp = format!(
                    "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                stream.write_all(resp.as_bytes()).unwrap();
            }
        });

        let img_path = dir.path().join("sample.png");
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 255]));
        img.save(&img_path).unwrap();
        let base = format!("http://{addr}");
        futures_lite::future::block_on(async {
            let creds = pair_device(dir.path(), &base, "123456", "TestPC")
                .await
                .unwrap();
            plugin
                .config(dir.path(), "view-mode", Some(&json!("compact")))
                .unwrap();
            plugin
                .config(dir.path(), "view-mode", Some(&json!("local-mode")))
                .unwrap();
            let mut store = SyncStore::open(dir.path()).unwrap();
            store
                .enqueue_record(
                    "setting",
                    "host",
                    "general",
                    Some("{\"theme\":\"dark\"}"),
                    false,
                )
                .unwrap();
            store
                .enqueue_clipboard(
                    "44444444-4444-4444-4444-444444444444",
                    1000,
                    false,
                    Some("{\"kind\":\"image\"}"),
                    Some("66666666-6666-6666-6666-666666666666"),
                    Some(img_path.to_str().unwrap()),
                )
                .unwrap();
            drop(store);

            assert!(sync_once(dir.path(), &creds).await.is_err());
            assert_eq!(SyncStore::open(dir.path()).unwrap().cursor().unwrap(), 0);
            let error = sync_once(dir.path(), &creds).await.unwrap_err();
            assert!(error.to_string().contains("409"));
            let store = SyncStore::open(dir.path()).unwrap();
            assert_eq!(store.pending_clipboard().unwrap().len(), 1);
            assert!(store.pending_records().unwrap().is_empty());
            let report = sync_once(dir.path(), &creds).await.unwrap();
            assert_eq!(report.pushed_records, 0);
            assert!(store.pending_clipboard().unwrap().is_empty());
            assert_eq!(report.pushed_clipboard, 1);
            assert_eq!(report.pulled_records, 2);
            assert_eq!(report.cursor, 3);
            assert_eq!(
                plugin.config(dir.path(), "view-mode", None).unwrap(),
                "peer-mode"
            );
            assert_eq!(
                plugin.config(dir.path(), "privateToken", None).unwrap(),
                "local-fixture"
            );

            let notes_db = crate::notes::open(&dir.path().join("notes.sqlite3")).unwrap();
            let notes = crate::notes::list(&notes_db, false).unwrap();
            assert_eq!(notes.len(), 1);
            assert_eq!(notes[0].draft.body, "from-peer");

            assert!(
                revoke_current_device(dir.path(), &creds)
                    .await
                    .unwrap()
                    .is_none()
            );
            assert!(StoredCredentials::read(dir.path()).unwrap().is_none());
        });
        server.join().unwrap();
        let seen = seen_paths.lock().unwrap();
        assert_eq!(seen.len(), 12);
        assert!(
            seen.iter()
                .any(|p| p == "PUT /v1/images/66666666-6666-6666-6666-666666666666/original")
        );
        assert!(
            seen.iter()
                .any(|p| p == "PUT /v1/images/66666666-6666-6666-6666-666666666666/thumbnail")
        );
    }
}
