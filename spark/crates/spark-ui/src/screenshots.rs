use crate::storage;
use async_process::windows::CommandExt;
use image::{ImageFormat, ImageReader};
use rusqlite::{Connection, params};
use serde_json::Value;
use std::{
    fs,
    io::{self, Read},
    os::windows::fs::MetadataExt,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

mod pins;
pub use pins::{PinBounds, PinOffer, pinned, save_bounds, set_pinned};

// Match the native screenshot provider's supported image dimensions.
const MAX_SIDE: u32 = 16_000;
const MAX_PIXELS: u64 = 64_000_000;
// Keep the unpinned screenshot history length from the existing Pane UI.
const UNPINNED_HISTORY: i64 = 50;

#[derive(Clone)]
pub struct Image {
    pub id: String,
    pub path: PathBuf,
    pub width: u32,
    pub height: u32,
    pub editable: bool,
    pub pinned: bool,
}

pub struct Capture {
    pub image: Image,
    pub recognize: bool,
}

mod engine;
pub use engine::{checkout, configure};

pub struct Session {
    child: async_process::Child,
    pool: Option<engine::Pool>,
    work: tempfile::TempDir,
    id: String,
    directory: PathBuf,
    editing: Option<String>,
}

impl Session {
    pub async fn start(
        directory: PathBuf,
        editing: Option<String>,
        pool: Option<engine::Pool>,
    ) -> crate::storage::Result<Self> {
        let program = engine::program()?;
        let folder = program.parent().unwrap();
        if !program.try_exists()? {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "The native screenshot component is missing",
            )
            .into());
        }
        let work = tempfile::tempdir()?;
        let id = Uuid::new_v4().simple().to_string();
        let mut args = vec![
            format!("--spark233-session={id}"),
            format!("--spark233-session-dir={}", work.path().display()),
            format!("--spark233-capture-max-side={MAX_SIDE}"),
            format!("--spark233-capture-max-pixels={MAX_PIXELS}"),
            "--spark233-pin-host=true".into(),
            format!("--spark233-pin-owner-pid={}", std::process::id()),
            "--auto-quit=true".into(),
        ];
        if let Some(id) = &editing {
            pins::prepare_edit(&directory, id, work.path())?;
            args.extend([
                "--spark233-edit-pin=true".into(),
                "--spark233-ocr-enabled=false".into(),
            ]);
        }
        let warm = if editing.is_none()
            && let Some(pool) = pool
        {
            pool.begin(&args).await
        } else {
            None
        };
        let (child, pool) = match warm {
            Some((child, pool)) => (child, Some(pool)),
            None => (
                async_process::Command::new(&program)
                    .creation_flags(0x08000000) /* CREATE_NO_WINDOW */
                    .kill_on_drop(true)
                    .current_dir(folder)
                    .args(args)
                    .spawn()?,
                None,
            ),
        };
        Ok(Self {
            child,
            pool,
            work,
            id,
            directory,
            editing,
        })
    }

    pub async fn finish(
        mut self,
        timer: gpui_kit::BackgroundExecutor,
        card: async_channel::Sender<PinOffer>,
        cancel: Arc<AtomicBool>,
    ) -> crate::storage::Result<Option<Capture>> {
        let pid = self.child.id();
        let mut attempt = 0;
        let mut accepted = None;
        let mut cancel_sent = false;
        // Match the 100 ms acknowledgement interval in Pane.Capture.
        let poll_interval = std::time::Duration::from_millis(100);
        let exit = loop {
            if let Some(status) = self.child.try_status()? {
                break status.success() && self.pool.is_none();
            }
            if accepted.is_none() && cancel.load(Ordering::Acquire) && !cancel_sent {
                storage::write_atomic(
                    &self.work.path().join("cancel.request"),
                    format!("{}:{pid}:cancel", self.id).as_bytes(),
                )?;
                cancel_sent = true;
            }
            if accepted.is_none()
                && !cancel_sent
                && let Some(pin) = pins::read_offer(self.work.path(), &self.id, pid, attempt)?
            {
                attempt = pin.attempt;
                match pin
                    .apply(
                        self.work.path(),
                        &self.directory,
                        self.editing.as_deref(),
                        &card,
                        &self.id,
                        pid,
                    )
                    .await
                {
                    Ok(image) => accepted = Some(image),
                    Err(error) => {
                        pin.acknowledge(self.work.path(), &self.id, pid, false)?;
                        card.send(PinOffer::Rejected(error.to_string())).await?;
                    }
                }
            }
            if self.pool.is_some() {
                use futures_lite::{AsyncReadExt, future::or};
                let mut byte = [0];
                let output = self.child.stdout.as_mut().unwrap();
                let message = or(async { Some(output.read_exact(&mut byte).await) }, async {
                    timer.timer(poll_interval).await;
                    None
                })
                .await;
                if let Some(result) = message {
                    result?;
                    if byte[0] != b'D' {
                        break false;
                    }
                    self.pool.take().unwrap().put_back(self.child);
                    break true;
                }
            } else {
                timer.timer(poll_interval).await;
            }
        };
        if let Some(image) = accepted {
            return Ok(Some(Capture {
                image,
                recognize: false,
            }));
        }
        if cancel_sent || cancel.load(Ordering::Acquire) {
            return Ok(None);
        }
        if !exit {
            return Err(
                io::Error::other("The native screenshot component exited with an error").into(),
            );
        }
        if self.editing.is_some() {
            return Ok(None);
        }
        accept(self.work.path(), &self.id, pid, &self.directory)
    }
}

fn accept(
    work: &Path,
    session: &str,
    pid: u32,
    directory: &Path,
) -> crate::storage::Result<Option<Capture>> {
    let result_path = work.join("capture.json");
    if !result_path.try_exists()? {
        return Ok(None);
    }
    let result: Value = serde_json::from_reader(open_regular(&result_path)?)?;
    if !matches_session(&result, session, pid, "capture")
        || result["image"].as_str() != Some("selection.png")
        || !matches!(result["action"].as_str(), Some("copy" | "save" | "ocr"))
    {
        return Err(io::Error::other("The capture result does not match this session").into());
    }
    let (bytes, width, height) = read_png(&work.join("selection.png"), &result)?;
    let assets = directory.join("screenshots");
    fs::create_dir_all(&assets)?;
    let path = assets.join(format!("{session}.png"));
    let db = open(directory)?;
    storage::write_atomic(&path, &bytes)?;
    if let Err(error) = db.execute(
        "INSERT INTO screenshots(id,width,height) VALUES (?1,?2,?3)",
        params![session, width, height],
    ) {
        fs::remove_file(&path)?;
        return Err(error.into());
    }
    Ok(Some(Capture {
        image: Image {
            id: session.to_owned(),
            path,
            width,
            height,
            editable: false,
            pinned: false,
        },
        recognize: result["action"] == "ocr",
    }))
}

fn matches_session(result: &Value, session: &str, pid: u32, kind: &str) -> bool {
    result["protocol"].as_u64() == Some(1)
        && result["pid"].as_u64() == Some(u64::from(pid))
        && result["sessionId"].as_str() == Some(session)
        && result["kind"].as_str() == Some(kind)
}

fn read_png(path: &Path, result: &Value) -> crate::storage::Result<(Vec<u8>, u32, u32)> {
    let mut bytes = Vec::new();
    open_regular(path)?.read_to_end(&mut bytes)?;
    let dimensions =
        ImageReader::with_format(io::Cursor::new(&bytes), ImageFormat::Png).into_dimensions()?;
    let (width, height) = dimensions;
    if !(1..=MAX_SIDE).contains(&width)
        || !(1..=MAX_SIDE).contains(&height)
        || u64::from(width) * u64::from(height) > MAX_PIXELS
        || result["width"].as_u64() != Some(u64::from(width))
        || result["height"].as_u64() != Some(u64::from(height))
    {
        return Err(io::Error::other("The capture dimensions do not match this session").into());
    }
    image::load_from_memory_with_format(&bytes, ImageFormat::Png)?;
    Ok((bytes, width, height))
}

pub(crate) fn open_regular(path: &Path) -> io::Result<fs::File> {
    let metadata = path.symlink_metadata()?;
    if !metadata.is_file() || metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
        return Err(io::Error::other(
            "Unexpected file in the screenshot session",
        ));
    }
    fs::File::open(path)
}

fn open(directory: &Path) -> crate::storage::Result<Connection> {
    fs::create_dir_all(directory)?;
    let db = Connection::open(directory.join("screenshots.sqlite3"))?;
    db.execute_batch("PRAGMA foreign_keys = ON;
    CREATE TABLE IF NOT EXISTS screenshots(
        sequence INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE, width INTEGER NOT NULL, height INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS pinned_images (
        id TEXT PRIMARY KEY REFERENCES screenshots(id) ON DELETE CASCADE,
        revision TEXT NOT NULL, pinned INTEGER NOT NULL,
        x INTEGER, y INTEGER, width INTEGER, height INTEGER
    );")?;
    Ok(db)
}

pub fn history(directory: &Path) -> crate::storage::Result<Vec<Image>> {
    let db = open(directory)?;
    let mut query = db.prepare(
        "SELECT s.id,s.width,s.height,p.revision,COALESCE(p.pinned, 0) FROM screenshots s
        LEFT JOIN pinned_images p ON p.id = s.id ORDER BY s.sequence DESC",
    )?;
    let rows = query.query_map([], |row| {
        let id: String = row.get(0)?;
        let revision: Option<String> = row.get(3)?;
        let pinned: i64 = row.get(4)?;
        let path = match &revision {
            Some(revision) => pins::revision_path(directory, &id, revision).join("image.png"),
            None => directory.join("screenshots").join(format!("{id}.png")),
        };
        Ok(Image {
            path,
            id,
            width: row.get(1)?,
            height: row.get(2)?,
            editable: revision.is_some(),
            pinned: pinned != 0,
        })
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

pub fn remove(directory: &Path, id: &str) -> crate::storage::Result<()> {
    let db = open(directory)?;
    db.execute("DELETE FROM screenshots WHERE id = ?1", [id])?;
    let plain = directory.join("screenshots").join(format!("{id}.png"));
    let edited = directory.join("screenshots").join(id);
    match if edited.try_exists()? {
        fs::remove_dir_all(edited)
    } else {
        fs::remove_file(plain)
    } {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

pub fn trim_unpinned(directory: &Path) -> crate::storage::Result<()> {
    let db = open(directory)?;
    let mut query = db.prepare(
        "SELECT s.id FROM screenshots s LEFT JOIN pinned_images p ON p.id=s.id
         WHERE COALESCE(p.pinned, 0)=0 ORDER BY s.sequence DESC LIMIT -1 OFFSET ?1",
    )?;
    let expired: Vec<String> = query
        .query_map([UNPINNED_HISTORY], |row| row.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in expired {
        remove(directory, &id)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_the_active_session_can_add_a_capture_to_history() {
        let session = tempfile::tempdir().unwrap();
        let data = tempfile::tempdir().unwrap();
        let expected = "test-session";
        let mut result = json!({
            "protocol": 1, "pid": 42, "sessionId": "different-session",
            "kind": "capture", "image": "selection.png", "action": "copy",
            "width": 3, "height": 2,
        });
        let manifest = session.path().join("capture.json");
        fs::write(&manifest, serde_json::to_vec(&result).unwrap()).unwrap();
        assert!(accept(session.path(), expected, 42, data.path()).is_err());
        assert!(history(data.path()).unwrap().is_empty());
        result["sessionId"] = expected.into();
        fs::write(&manifest, serde_json::to_vec(&result).unwrap()).unwrap();
        image::RgbImage::new(3, 2)
            .save(session.path().join("selection.png"))
            .unwrap();
        let added = accept(session.path(), expected, 42, data.path())
            .unwrap()
            .unwrap()
            .image;
        assert_eq!((added.width, added.height), (3, 2));
        let stored = history(data.path()).unwrap();
        assert_eq!(stored.len(), 1);
        assert_eq!(stored[0].path, added.path);
        assert!(stored[0].path.is_file());
    }
}
