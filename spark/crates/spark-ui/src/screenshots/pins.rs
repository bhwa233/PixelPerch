use super::{Image, matches_session, open, open_regular, read_png, remove};
use crate::storage;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    fs, io,
    io::Read,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct PinBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

pub enum PinOffer {
    Show(
        Image,
        Option<PinBounds>,
        async_channel::Sender<Result<(), String>>,
    ),
    Close(String),
    Rejected(String),
}

pub(super) struct Request {
    pub attempt: u32,
    result: Value,
}

pub(super) fn read_offer(
    work: &Path,
    session: &str,
    pid: u32,
    previous: u32,
) -> crate::storage::Result<Option<Request>> {
    let path = work.join("pin.json");
    if !path.try_exists()? {
        return Ok(None);
    }
    let result: Value = serde_json::from_reader(open_regular(&path)?)?;
    let attempt = result["attempt"]
        .as_u64()
        .and_then(|value| u32::try_from(value).ok());
    if !matches_session(&result, session, pid, "pin") {
        return Err(io::Error::other("The pin does not match the active capture session").into());
    }
    let attempt = attempt
        .filter(|&value| value > 0)
        .ok_or_else(|| io::Error::other("The pin has an invalid attempt number"))?;
    Ok((attempt > previous).then_some(Request { attempt, result }))
}

impl Request {
    pub async fn apply(
        &self,
        work: &Path,
        data: &Path,
        edit: Option<&str>,
        card: &async_channel::Sender<PinOffer>,
        session: &str,
        pid: u32,
    ) -> crate::storage::Result<Image> {
        let id = edit.unwrap_or(session);
        let revision = uuid::Uuid::new_v4().simple().to_string();
        let previous = current(data, id)?;
        if edit.is_some() && previous.is_none() {
            return Err(io::Error::other("The editable screenshot no longer exists").into());
        }
        let (image, bounds) = self.stage(work, data, id, &revision)?;
        if let Some((old_revision, _, _)) = &previous {
            let db = open(data)?;
            let published = db.execute(
                "UPDATE pinned_images SET revision=?1 WHERE id=?2 AND revision=?3
                    AND EXISTS(SELECT 1 FROM screenshots WHERE id=?2 AND width=?4 AND height=?5)",
                params![revision, id, old_revision, image.width, image.height],
            );
            if !matches!(published, Ok(1)) {
                erase_revision(data, id, &revision)?;
                published?;
                return Err(io::Error::other("The screenshot changed during the edit").into());
            }
            if let Err(error) = self.acknowledge(work, session, pid, true) {
                db.execute(
                    "UPDATE pinned_images SET revision=?1 WHERE id=?2",
                    params![old_revision, id],
                )?;
                erase_revision(data, id, &revision)?;
                return Err(error.into());
            }
        } else {
            if let Err(error) = insert(data, &image, &revision, bounds) {
                erase_revision(data, id, &revision)?;
                return Err(error);
            }
            let (send, response) = async_channel::bounded(1);
            let shown = async {
                card.send(PinOffer::Show(image.clone(), bounds, send))
                    .await?;
                response.recv().await?.map_err(io::Error::other)?;
                self.acknowledge(work, session, pid, true)?;
                Ok::<_, Box<dyn std::error::Error + Send + Sync>>(())
            }
            .await;
            if let Err(error) = shown {
                remove(data, id)?;
                card.send(PinOffer::Close(id.to_owned())).await?;
                return Err(error);
            }
        }
        Ok(image)
    }

    fn stage(
        &self,
        work: &Path,
        data: &Path,
        id: &str,
        revision: &str,
    ) -> crate::storage::Result<(Image, Option<PinBounds>)> {
        let result = &self.result;
        if result["action"] != "pin"
            || result["image"] != "pin.png"
            || result["source"] != "pin-source.png"
            || result["document"] != "pin-document.json"
        {
            return Err(io::Error::other("The pin request names unexpected assets").into());
        }
        let (image, width, height) = read_png(&work.join("pin.png"), result)?;
        let (source, _, _) = read_png(&work.join("pin-source.png"), result)?;
        let mut doc = Vec::new();
        open_regular(&work.join("pin-document.json"))?.read_to_end(&mut doc)?;
        let document: Value = serde_json::from_slice(&doc)?;
        if !valid_document(&document, width, height) {
            return Err(io::Error::other("The pin document does not match its images").into());
        }
        let bounds = result
            .get("bounds")
            .map(|value| serde_json::from_value::<PinBounds>(value.clone()))
            .transpose()?;
        if bounds.is_some_and(|bounds| bounds.width <= 0 || bounds.height <= 0) {
            return Err(io::Error::other("Invalid desktop pin bounds").into());
        }
        let target = revision_path(data, id, revision);
        let parent = data.join("screenshots").join(id);
        fs::create_dir_all(&parent)?;
        let pending = tempfile::tempdir_in(parent)?;
        storage::write_atomic(&pending.path().join("image.png"), &image)?;
        storage::write_atomic(&pending.path().join("source.png"), &source)?;
        storage::write_atomic(&pending.path().join("document.json"), &doc)?;
        fs::rename(pending.path(), &target)?;
        Ok((
            Image {
                id: id.to_owned(),
                path: target.join("image.png"),
                width,
                height,
                editable: true,
                pinned: true,
            },
            bounds,
        ))
    }

    pub(super) fn acknowledge(
        &self,
        work: &Path,
        session: &str,
        pid: u32,
        accepted: bool,
    ) -> io::Result<()> {
        let status = if accepted { "accepted" } else { "rejected" };
        let attempt = self.attempt;
        storage::write_atomic(
            &work.join(format!("pin-{attempt}.ack")),
            format!("{session}:{pid}:{attempt}:{status}").as_bytes(),
        )
    }
}

fn insert(
    directory: &Path,
    image: &Image,
    revision: &str,
    bounds: Option<PinBounds>,
) -> crate::storage::Result<()> {
    let mut db = open(directory)?;
    let tx = db.transaction()?;
    tx.execute(
        "INSERT INTO screenshots(id,width,height) VALUES (?1,?2,?3)",
        params![image.id, image.width, image.height],
    )?;
    tx.execute("INSERT INTO pinned_images(id,revision,pinned,x,y,width,height) VALUES (?1,?2,1,?3,?4,?5,?6)",
        params![image.id, revision, bounds.map(|b| b.x), bounds.map(|b| b.y), bounds.map(|b| b.width), bounds.map(|b| b.height)])?;
    tx.commit()?;
    Ok(())
}

pub(super) fn prepare_edit(directory: &Path, id: &str, work: &Path) -> crate::storage::Result<()> {
    let (revision, _, bounds) = current(directory, id)?
        .ok_or_else(|| io::Error::other("This screenshot has no edit document"))?;
    let source = revision_path(directory, id, &revision);
    fs::copy(source.join("source.png"), work.join("edit-source.png"))?;
    fs::copy(
        source.join("document.json"),
        work.join("edit-document.json"),
    )?;
    if let Some(bounds) = bounds {
        fs::write(work.join("edit-bounds.json"), serde_json::to_vec(&bounds)?)?;
    }
    Ok(())
}

fn current(
    directory: &Path,
    id: &str,
) -> crate::storage::Result<Option<(String, bool, Option<PinBounds>)>> {
    let db = open(directory)?;
    Ok(db
        .query_row(
            "SELECT revision,pinned,x,y,width,height FROM pinned_images WHERE id=?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, read_bounds(row, 2)?)),
        )
        .optional()?)
}

pub fn pinned(directory: &Path) -> crate::storage::Result<Vec<(Image, Option<PinBounds>)>> {
    let db = open(directory)?;
    let mut query = db.prepare(
        "SELECT id, s.width, s.height, revision, x, y, p.width, p.height
        FROM pinned_images p JOIN screenshots s USING(id) WHERE pinned=1 ORDER BY s.sequence",
    )?;
    let rows = query.query_map([], |row| {
        let id: String = row.get(0)?;
        let revision: String = row.get(3)?;
        let bounds = read_bounds(row, 4)?;
        Ok((
            Image {
                path: revision_path(directory, &id, &revision).join("image.png"),
                id,
                width: row.get(1)?,
                height: row.get(2)?,
                editable: true,
                pinned: true,
            },
            bounds,
        ))
    })?;
    Ok(rows.collect::<rusqlite::Result<_>>()?)
}

fn read_bounds(row: &rusqlite::Row<'_>, offset: usize) -> rusqlite::Result<Option<PinBounds>> {
    let Some(x) = row.get::<_, Option<i32>>(offset)? else {
        return Ok(None);
    };
    Ok(Some(PinBounds {
        x,
        y: row.get(offset + 1)?,
        width: row.get(offset + 2)?,
        height: row.get(offset + 3)?,
    }))
}

pub fn set_pinned(directory: &Path, id: &str, pinned: bool) -> crate::storage::Result<()> {
    let db = open(directory)?;
    db.execute(
        "UPDATE pinned_images SET pinned=?1 WHERE id=?2",
        params![pinned, id],
    )?;
    Ok(())
}

pub fn save_bounds(directory: &Path, id: &str, bounds: PinBounds) -> crate::storage::Result<()> {
    let db = open(directory)?;
    db.execute(
        "UPDATE pinned_images SET x=?1,y=?2,width=?3,height=?4 WHERE id=?5",
        params![bounds.x, bounds.y, bounds.width, bounds.height, id],
    )?;
    Ok(())
}

pub(super) fn revision_path(directory: &Path, id: &str, revision: &str) -> PathBuf {
    directory.join("screenshots").join(id).join(revision)
}

fn valid_document(document: &Value, width: u32, height: u32) -> bool {
    if document["version"] != 1 || document["width"] != width || document["height"] != height {
        return false;
    }
    match document["format"].as_str() {
        Some("spark233-pin") => document["shapes"].is_array(),
        Some("spark233-snowdraw") => {
            document["origin"].as_array().is_some_and(|origin| {
                origin.len() == 2
                    && origin
                        .iter()
                        .all(|v| v.as_f64().is_some_and(f64::is_finite))
            }) && document["engine"].is_object()
        }
        _ => false,
    }
}

fn erase_revision(directory: &Path, id: &str, revision: &str) -> io::Result<()> {
    fs::remove_dir_all(revision_path(directory, id, revision))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };

    #[test]
    fn pin_handoff_rejects_failed_cards_and_edits_preserve_layout() {
        let data = tempfile::tempdir().unwrap();
        let work = tempfile::tempdir().unwrap();
        let (data, work) = (data.path(), work.path());
        let result = serde_json::json!({
            "protocol": 1, "sessionId": "original", "pid": 17, "kind": "pin", "attempt": 1,
            "action": "pin", "image": "pin.png", "source": "pin-source.png", "document": "pin-document.json",
            "width": 4, "height": 3, "bounds": { "x": 10, "y": 20, "width": 100, "height": 80 }
        });
        fs::write(work.join("pin.json"), serde_json::to_vec(&result).unwrap()).unwrap();
        let request = read_offer(work, "original", 17, 0).unwrap().unwrap();
        fs::write(
            work.join("pin-document.json"),
            br#"{"format":"spark233-pin","version":1,"width":4,"height":3,"shapes":[]}"#,
        )
        .unwrap();
        image::RgbImage::new(4, 3)
            .save(work.join("pin-source.png"))
            .unwrap();
        image::RgbImage::new(4, 3)
            .save(work.join("pin.png"))
            .unwrap();
        let (notify, events) = async_channel::bounded(2);
        let mut cx = Context::from_waker(Waker::noop());
        let mut first = std::pin::pin!(request.apply(work, data, None, &notify, "original", 17));
        assert!(first.as_mut().poll(&mut cx).is_pending());
        let PinOffer::Show(_, _, response) = events.try_recv().unwrap() else {
            panic!("expected a card offer")
        };
        response
            .try_send(Err("Card creation failed".to_owned()))
            .unwrap();
        assert!(matches!(first.as_mut().poll(&mut cx), Poll::Ready(Err(_))));
        assert!(matches!(events.try_recv(), Ok(PinOffer::Close(id)) if id == "original"));
        assert!(super::super::history(data).unwrap().is_empty());
        assert!(!work.join("pin-1.ack").exists());

        let mut second = std::pin::pin!(request.apply(work, data, None, &notify, "original", 17));
        assert!(second.as_mut().poll(&mut cx).is_pending());
        let PinOffer::Show(_, _, response) = events.try_recv().unwrap() else {
            panic!("expected a card offer")
        };
        response.try_send(Ok(())).unwrap();
        let Poll::Ready(Ok(original)) = second.as_mut().poll(&mut cx) else {
            panic!("pin failed")
        };
        assert_eq!(
            fs::read_to_string(work.join("pin-1.ack")).unwrap(),
            "original:17:1:accepted"
        );
        save_bounds(
            data,
            "original",
            PinBounds {
                x: -190,
                y: 29,
                width: 255,
                height: 191,
            },
        )
        .unwrap();
        prepare_edit(data, "original", work).unwrap();
        let bounds: PinBounds =
            serde_json::from_slice(&fs::read(work.join("edit-bounds.json")).unwrap()).unwrap();
        assert_eq!(
            (bounds.x, bounds.y, bounds.width, bounds.height),
            (-190, 29, 255, 191)
        );
        image::RgbImage::from_pixel(4, 3, image::Rgb([9, 4, 2]))
            .save(work.join("pin.png"))
            .unwrap();
        let mut edited =
            std::pin::pin!(request.apply(work, data, Some("original"), &notify, "edit", 18));
        let Poll::Ready(Ok(edited)) = edited.as_mut().poll(&mut cx) else {
            panic!("edit failed")
        };
        assert_ne!(original.path, edited.path);
        let cards = pinned(data).unwrap();
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].0.id, "original");
        assert_eq!(cards[0].0.path, edited.path);
        assert_eq!(cards[0].1.unwrap().x, -190);
        assert_eq!(
            image::open(&edited.path)
                .unwrap()
                .to_rgb8()
                .get_pixel(0, 0)
                .0,
            [9, 4, 2]
        );
    }

    #[test]
    fn snowdraw_pin_document_is_accepted_with_matching_dimensions() {
        let valid = serde_json::json!({
            "format": "spark233-snowdraw",
            "version": 1,
            "width": 120,
            "height": 80,
            "origin": [10.0, 20.0],
            "engine": {}
        });
        assert!(valid_document(&valid, 120, 80));
        assert!(!valid_document(&valid, 121, 80));
        let invalid = serde_json::json!({
            "format": "spark233-snowdraw",
            "version": 1,
            "width": 120,
            "height": 80,
            "origin": [10.0],
            "engine": {}
        });
        assert!(!valid_document(&invalid, 120, 80));
    }
}
