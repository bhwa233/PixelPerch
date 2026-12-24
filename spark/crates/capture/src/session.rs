use anyhow::{Context, Result, anyhow};
use image::{ImageFormat, RgbaImage};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use snow_draw_gpui::{CanvasDocument, DrawingSnapshot, SourceImage, engine::Point};
use std::{
    fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
};
use windows::Win32::{
    Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND},
    Graphics::Gdi::{BI_BITFIELDS, BITMAPV5HEADER},
    System::{
        DataExchange::{
            CloseClipboard, EmptyClipboard, OpenClipboard, RegisterClipboardFormatW,
            SetClipboardData,
        },
        Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
    },
};
use windows::core::w;

/// Matches `spark233` host capture limits in `src/Pane.Rust/src/screenshots.rs`.
pub const DEFAULT_MAX_SIDE: u32 = 16_000;
pub const DEFAULT_MAX_PIXELS: u64 = 64_000_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinBounds {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

#[derive(Clone, Debug)]
pub struct SessionConfig {
    pub session_id: Option<String>,
    pub session_dir: Option<PathBuf>,
    pub max_side: u32,
    pub max_pixels: u64,
    pub pin_host: bool,
    pub pin_owner_pid: Option<u32>,
    pub edit_pin: bool,
    pub ocr_enabled: bool,
    pub auto_quit: bool,
}

impl Default for SessionConfig {
    fn default() -> Self {
        Self {
            session_id: None,
            session_dir: None,
            max_side: DEFAULT_MAX_SIDE,
            max_pixels: DEFAULT_MAX_PIXELS,
            pin_host: false,
            pin_owner_pid: None,
            edit_pin: false,
            ocr_enabled: true,
            auto_quit: true,
        }
    }
}

impl SessionConfig {
    pub fn from_args(args: impl IntoIterator<Item = String>) -> Result<Self> {
        let mut config = Self::default();
        for arg in args {
            if let Some(value) = arg.strip_prefix("--spark233-session=") {
                if value.is_empty()
                    || value.len() > 80
                    || !value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
                {
                    return Err(anyhow!("invalid --spark233-session value"));
                }
                config.session_id = Some(value.to_owned());
            } else if let Some(value) = arg.strip_prefix("--spark233-session-dir=") {
                let path = PathBuf::from(value);
                if !path.is_absolute() || !path.is_dir() {
                    return Err(anyhow!(
                        "--spark233-session-dir must be an existing absolute directory"
                    ));
                }
                config.session_dir = Some(path);
            } else if let Some(value) = arg.strip_prefix("--spark233-capture-max-side=") {
                config.max_side = value.parse::<u32>().context("parse max-side")?;
            } else if let Some(value) = arg.strip_prefix("--spark233-capture-max-pixels=") {
                config.max_pixels = value.parse::<u64>().context("parse max-pixels")?;
            } else if let Some(value) = arg.strip_prefix("--spark233-pin-host=") {
                config.pin_host = parse_bool(value);
            } else if let Some(value) = arg.strip_prefix("--spark233-pin-owner-pid=") {
                config.pin_owner_pid = Some(value.parse::<u32>().context("parse pin-owner-pid")?);
            } else if let Some(value) = arg.strip_prefix("--spark233-edit-pin=") {
                config.edit_pin = parse_bool(value);
            } else if let Some(value) = arg.strip_prefix("--spark233-ocr-enabled=") {
                config.ocr_enabled = parse_bool(value);
            } else if let Some(value) = arg.strip_prefix("--auto-quit=") {
                config.auto_quit = parse_bool(value);
            }
        }
        Ok(config)
    }

    pub fn host_session(&self) -> Option<(&str, &Path)> {
        Some((self.session_id.as_deref()?, self.session_dir.as_deref()?))
    }

    pub fn cancel_requested(&self) -> bool {
        let Some((id, dir)) = self.host_session() else {
            return false;
        };
        let expected = format!("{id}:{}:cancel", std::process::id());
        fs::read_to_string(dir.join("cancel.request"))
            .map(|content| content.trim() == expected)
            .unwrap_or(false)
    }

    pub fn publish_capture(
        &self,
        action: &str,
        png_bytes: &[u8],
        width: u32,
        height: u32,
    ) -> Result<()> {
        let Some((id, dir)) = self.host_session() else {
            return Ok(());
        };
        write_atomic(&dir.join("selection.png"), png_bytes)?;
        let manifest = json!({
            "protocol": 1,
            "sessionId": id,
            "kind": "capture",
            "pid": std::process::id(),
            "image": "selection.png",
            "action": action,
            "width": width,
            "height": height,
        });
        write_atomic(&dir.join("capture.json"), &serde_json::to_vec(&manifest)?)?;
        Ok(())
    }

    // The protocol writes three separate artifacts and their dimensions as one
    // offer. Keep these fields explicit for the host handoff contract.
    #[allow(clippy::too_many_arguments)]
    pub fn publish_pin(
        &self,
        attempt: u32,
        png_bytes: &[u8],
        source_png_bytes: &[u8],
        document_json: &[u8],
        width: u32,
        height: u32,
        bounds: Option<PinBounds>,
    ) -> Result<()> {
        let Some((id, dir)) = self.host_session() else {
            return Err(anyhow!("pin host session is not configured"));
        };
        write_atomic(&dir.join("pin.png"), png_bytes)?;
        write_atomic(&dir.join("pin-source.png"), source_png_bytes)?;
        write_atomic(&dir.join("pin-document.json"), document_json)?;
        let mut manifest = json!({
            "protocol": 1,
            "sessionId": id,
            "kind": "pin",
            "pid": std::process::id(),
            "attempt": attempt,
            "action": "pin",
            "image": "pin.png",
            "source": "pin-source.png",
            "document": "pin-document.json",
            "width": width,
            "height": height,
        });
        if let Some(bounds) = bounds {
            manifest["bounds"] = serde_json::to_value(bounds)?;
        }
        write_atomic(&dir.join("pin.json"), &serde_json::to_vec(&manifest)?)?;
        Ok(())
    }

    pub fn poll_pin_ack(&self, attempt: u32) -> Option<bool> {
        let (id, dir) = self.host_session()?;
        let path = dir.join(format!("pin-{attempt}.ack"));
        let content = fs::read_to_string(path).ok()?;
        let trimmed = content.trim();
        let prefix = format!("{id}:{}:{attempt}:", std::process::id());
        let status = trimmed.strip_prefix(&prefix)?;
        match status {
            "accepted" => Some(true),
            "rejected" => Some(false),
            _ => None,
        }
    }

    pub fn load_edit_pin(&self) -> Result<EditPinInput> {
        let (_, dir) = self
            .host_session()
            .ok_or_else(|| anyhow!("edit-pin requires --spark233-session-dir"))?;
        let source_bytes = fs::read(dir.join("edit-source.png")).context("read edit-source.png")?;
        let source_rgba = image::load_from_memory_with_format(&source_bytes, ImageFormat::Png)
            .context("decode edit-source.png")?
            .to_rgba8();
        let (width, height) = source_rgba.dimensions();
        let doc_bytes =
            fs::read(dir.join("edit-document.json")).context("read edit-document.json")?;
        let doc_json: Value =
            serde_json::from_slice(&doc_bytes).context("parse edit-document.json")?;
        let bounds = fs::read(dir.join("edit-bounds.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<PinBounds>(&bytes).ok());

        let (document, origin) = decode_pin_document(&doc_json, source_rgba.clone())?;
        Ok(EditPinInput {
            document,
            source_rgba,
            origin,
            width,
            height,
            bounds,
        })
    }
}

pub struct EditPinInput {
    pub document: CanvasDocument,
    pub source_rgba: RgbaImage,
    pub origin: [f64; 2],
    pub width: u32,
    pub height: u32,
    pub bounds: Option<PinBounds>,
}

pub fn encode_pin_document(
    document: &CanvasDocument,
    width: u32,
    height: u32,
    origin: [f64; 2],
) -> Result<Vec<u8>> {
    let engine_bytes = document
        .engine()
        .serialize_document_session()
        .map_err(|e| anyhow!("serialize snow-draw engine session: {e:?}"))?;
    let engine: Value = serde_json::from_slice(&engine_bytes)?;
    let envelope = json!({
        "format": "spark233-snowdraw",
        "version": 1,
        "width": width,
        "height": height,
        "origin": origin,
        "engine": engine,
    });
    Ok(serde_json::to_vec(&envelope)?)
}

pub fn decode_pin_document(
    envelope: &Value,
    source_rgba: RgbaImage,
) -> Result<(CanvasDocument, [f64; 2])> {
    if envelope["format"].as_str() == Some("spark233-snowdraw") && envelope["version"] == 1 {
        let origin = envelope["origin"]
            .as_array()
            .and_then(|arr| Some([arr.first()?.as_f64()?, arr.get(1)?.as_f64()?]))
            .unwrap_or([0.0, 0.0]);
        let drawing_file = json!({
            "schema": 1,
            "engine": envelope["engine"],
            "background": Value::Null,
        });
        let snapshot = DrawingSnapshot::decode(&serde_json::to_vec(&drawing_file)?)
            .context("decode snowdraw engine snapshot")?;
        let mut document = snapshot
            .into_document()
            .context("restore snowdraw document")?;
        let source =
            SourceImage::new(source_rgba)?.with_placement(Point::new(origin[0], origin[1]), 1.0)?;
        document.set_background(Some(source));
        return Ok((document, origin));
    }
    // Legacy `spark233-pin` documents cannot replay old Direct2D shapes directly; open the pristine
    // source image cleanly so the user can still view, annotate, and save a new revision.
    let mut document = CanvasDocument::default();
    let source = SourceImage::new(source_rgba)?;
    document.set_background(Some(source));
    Ok((document, [0.0, 0.0]))
}

pub fn encode_png(rgba: &RgbaImage) -> Result<Vec<u8>> {
    let mut out = Cursor::new(Vec::new());
    rgba.write_to(&mut out, ImageFormat::Png)
        .context("encode RGBA image to PNG")?;
    Ok(out.into_inner())
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = path.with_file_name(format!(
        "{}.partial",
        path.file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("output")
    ));
    let mut file = fs::File::create(&tmp)?;
    file.write_all(bytes)?;
    file.sync_all()?;
    drop(file);
    fs::rename(&tmp, path)?;
    Ok(())
}

// Own movable memory until SetClipboardData transfers it to Windows.
// Dropping a cancelled preparation or failed copy releases the allocation.
pub struct ClipboardBlock(HGLOBAL);

// SAFETY: only unlocked, exclusively owned handles leave the preparing thread.
unsafe impl Send for ClipboardBlock {}

impl Drop for ClipboardBlock {
    fn drop(&mut self) {
        unsafe {
            let _ = GlobalFree(Some(self.0));
        }
    }
}

impl ClipboardBlock {
    fn allocate(size: usize, fill: impl FnOnce(*mut u8)) -> Result<Self> {
        unsafe {
            let block = Self(GlobalAlloc(GMEM_MOVEABLE, size)?);
            let ptr = GlobalLock(block.0).cast::<u8>();
            if ptr.is_null() {
                return Err(anyhow!("GlobalLock failed"));
            }
            fill(ptr);
            let _ = GlobalUnlock(block.0);
            Ok(block)
        }
    }

    fn submit(self, format: u32) -> Result<()> {
        unsafe {
            SetClipboardData(format, Some(HANDLE(self.0.0)))?;
        }
        std::mem::forget(self);
        Ok(())
    }

    pub fn dib(rgba: &RgbaImage) -> Result<Self> {
        let (width, height) = rgba.dimensions();
        let header_size = std::mem::size_of::<BITMAPV5HEADER>();
        let pixel_bytes = width as usize * height as usize * 4;
        let dib_size = header_size + pixel_bytes;

        let header = BITMAPV5HEADER {
            bV5Size: header_size as u32,
            bV5Width: width as i32,
            bV5Height: -(height as i32), // top-down DIB
            bV5Planes: 1,
            bV5BitCount: 32,
            bV5Compression: BI_BITFIELDS,
            bV5SizeImage: pixel_bytes as u32,
            bV5RedMask: 0x00FF_0000,
            bV5GreenMask: 0x0000_FF00,
            bV5BlueMask: 0x0000_00FF,
            bV5AlphaMask: 0xFF00_0000,
            bV5CSType: 0x7352_4742, // LCS_sRGB ('sRGB')
            ..Default::default()
        };

        Self::allocate(dib_size, |ptr| unsafe {
            std::ptr::copy_nonoverlapping(
                (&header as *const BITMAPV5HEADER).cast::<u8>(),
                ptr,
                header_size,
            );
            let dst = std::slice::from_raw_parts_mut(ptr.add(header_size), pixel_bytes);
            for (pixel, &[r, g, b, a]) in dst
                .as_chunks_mut::<4>()
                .0
                .iter_mut()
                .zip(rgba.as_raw().as_chunks::<4>().0)
            {
                *pixel = [b, g, r, a];
            }
        })
    }

    pub fn png(rgba: &RgbaImage) -> Result<(Self, Vec<u8>)> {
        use image::{
            ExtendedColorType, ImageEncoder,
            codecs::png::{CompressionType, FilterType, PngEncoder},
        };
        let mut bytes = Vec::new();
        PngEncoder::new_with_quality(&mut bytes, CompressionType::Fast, FilterType::NoFilter)
            .write_image(rgba, rgba.width(), rgba.height(), ExtendedColorType::Rgba8)?;
        let block = Self::allocate(bytes.len(), |ptr| unsafe {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        })?;
        Ok((block, bytes))
    }
}

// Publish both formats together so clipboard listeners see one complete copy.
pub fn copy_image_to_clipboard(
    owner: Option<HWND>,
    dib: ClipboardBlock,
    png: ClipboardBlock,
) -> Result<()> {
    unsafe {
        let format = RegisterClipboardFormatW(w!("PNG"));
        OpenClipboard(owner).context("open Windows clipboard")?;
        let result = (|| -> Result<()> {
            EmptyClipboard().context("empty Windows clipboard")?;
            dib.submit(17).context("SetClipboardData CF_DIBV5")?;
            if format != 0 {
                let _ = png.submit(format);
            }
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

pub fn copy_text_to_clipboard(text: &str) -> Result<()> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * 2;
    unsafe {
        OpenClipboard(None).context("open Windows clipboard")?;
        let result = (|| -> Result<()> {
            EmptyClipboard().context("empty Windows clipboard")?;
            let h_mem: HGLOBAL = GlobalAlloc(GMEM_MOVEABLE, byte_len)?;
            let ptr = GlobalLock(h_mem) as *mut u16;
            if ptr.is_null() {
                return Err(anyhow!("GlobalLock failed for CF_UNICODETEXT"));
            }
            std::ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len());
            let _ = GlobalUnlock(h_mem);
            const CF_UNICODETEXT: u32 = 13;
            SetClipboardData(CF_UNICODETEXT, Some(HANDLE(h_mem.0)))
                .context("SetClipboardData CF_UNICODETEXT")?;
            Ok(())
        })();
        let _ = CloseClipboard();
        result
    }
}

fn parse_bool(value: &str) -> bool {
    matches!(value.to_ascii_lowercase().as_str(), "1" | "true" | "yes")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clipboard_formats_preserve_top_down_pixels_and_alpha() {
        let rgba = RgbaImage::from_raw(1, 2, vec![1, 2, 3, 4, 255, 0, 10, 255]).unwrap();
        let dib = ClipboardBlock::dib(&rgba).unwrap();
        let (png, bytes) = ClipboardBlock::png(&rgba).unwrap();
        unsafe {
            let header = GlobalLock(dib.0).cast::<BITMAPV5HEADER>();
            assert!(!header.is_null());
            assert_eq!((*header).bV5Height, -2);
            assert_eq!((*header).bV5Width, 1);
            assert_eq!(
                std::slice::from_raw_parts(header.add(1).cast::<u8>(), 8),
                &[3, 2, 1, 4, 10, 0, 255, 255]
            );
            let _ = GlobalUnlock(dib.0);
            let ptr = GlobalLock(png.0).cast::<u8>();
            assert!(!ptr.is_null());
            assert_eq!(std::slice::from_raw_parts(ptr, bytes.len()), bytes);
            let _ = GlobalUnlock(png.0);
        }
        assert_eq!(image::load_from_memory(&bytes).unwrap().into_rgba8(), rgba);
    }

    #[test]
    fn snowdraw_pin_document_roundtrips() {
        let img = RgbaImage::from_pixel(16, 12, image::Rgba([20, 40, 60, 255]));
        let mut doc = CanvasDocument::default();
        let src = SourceImage::new(img.clone())
            .unwrap()
            .with_placement(Point::new(100.0, 200.0), 1.0)
            .unwrap();
        doc.set_background(Some(src));

        let bytes = encode_pin_document(&doc, 16, 12, [100.0, 200.0]).unwrap();
        let envelope: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(envelope["format"], "spark233-snowdraw");
        assert_eq!(envelope["version"], 1);
        assert_eq!(envelope["width"], 16);
        assert_eq!(envelope["height"], 12);

        let (restored, origin) = decode_pin_document(&envelope, img).unwrap();
        assert_eq!(origin, [100.0, 200.0]);
        assert_eq!(restored.background().unwrap().dimensions(), [16, 12]);
    }

    #[test]
    fn session_protocol_publish_cancel_and_pin_ack() {
        let dir = std::env::temp_dir().join(format!("pane-capture-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let cfg = SessionConfig::from_args([
            "--spark233-session=abc_123".to_owned(),
            format!("--spark233-session-dir={}", dir.display()),
            "--spark233-pin-host=true".to_owned(),
            "--spark233-ocr-enabled=false".to_owned(),
        ])
        .unwrap();
        assert!(cfg.pin_host);
        assert!(!cfg.ocr_enabled);
        assert!(!cfg.cancel_requested());

        cfg.publish_capture("copy", b"png-bytes", 10, 20).unwrap();
        let manifest: Value =
            serde_json::from_slice(&fs::read(dir.join("capture.json")).unwrap()).unwrap();
        assert_eq!(manifest["protocol"], 1);
        assert_eq!(manifest["sessionId"], "abc_123");
        assert_eq!(manifest["action"], "copy");
        assert_eq!(manifest["width"], 10);
        assert_eq!(manifest["height"], 20);

        let pid = std::process::id();
        fs::write(dir.join("pin-1.ack"), format!("abc_123:{pid}:1:accepted")).unwrap();
        assert_eq!(cfg.poll_pin_ack(1), Some(true));
        fs::write(dir.join("pin-2.ack"), format!("abc_123:{pid}:2:rejected")).unwrap();
        assert_eq!(cfg.poll_pin_ack(2), Some(false));

        fs::write(dir.join("cancel.request"), format!("abc_123:{pid}:cancel")).unwrap();
        assert!(cfg.cancel_requested());

        let _ = fs::remove_dir_all(&dir);
    }
}
