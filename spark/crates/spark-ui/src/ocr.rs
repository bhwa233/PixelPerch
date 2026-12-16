use image::{DynamicImage, imageops::FilterType};
use std::io;
use std::path::Path;
use std::sync::Arc;
use windows::Graphics::Imaging::{BitmapAlphaMode, BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};

pub struct Recognition {
    pub image: Arc<gpui_kit::Image>,
    pub lines: Vec<Line>,
    pub backend: String,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct Line {
    pub text: String,
    pub fragments: Vec<Fragment>,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub struct Fragment {
    pub text: String,
    pub rect: [f32; 4],
}

impl Recognition {
    pub fn text(&self) -> String {
        self.lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>()
            .join("\n")
    }

    pub fn selected_text(&self, (start, end): (usize, usize)) -> String {
        let mut offset = 0;
        let mut selected = Vec::new();
        for line in &self.lines {
            let words = &line.fragments;
            let next = offset + words.len();
            if start < next && end >= offset {
                let first = start.saturating_sub(offset);
                let last = (end - offset).min(words.len() - 1);
                let mut cursor = 0;
                let mut spans = Vec::new();
                for word in words {
                    let Some(index) = line.text[cursor..].find(&word.text) else {
                        break;
                    };
                    let left = cursor + index;
                    cursor = left + word.text.len();
                    spans.push(left..cursor);
                }
                if let (Some(left), Some(right)) = (spans.get(first), spans.get(last)) {
                    selected.push(line.text[left.start..right.end].to_owned());
                } else {
                    selected.push(
                        words[first..=last]
                            .iter()
                            .map(|word| word.text.as_str())
                            .collect::<Vec<_>>()
                            .join(" "),
                    );
                }
            }
            offset = next;
        }
        selected.join("\n")
    }
}

pub async fn from_path(path: &Path) -> crate::storage::Result<Recognition> {
    let preview = preview(std::fs::read(path)?)?;
    let source = image::load_from_memory(&preview.bytes)?;
    let exe = std::env::current_exe()?;
    let directory = exe
        .parent()
        .ok_or_else(|| io::Error::other("The Pane executable has no parent directory"))?
        .join("NativeOcr");
    let (lines, backend) = match native(&source, &directory).await {
        Ok(lines) => (lines, "ImageReader".to_owned()),
        Err(native_error) => {
            let lines = windows_recognize(source).map_err(|windows_error| {
                io::Error::other(format!(
                    "ImageReader: {native_error}. Windows OCR: {windows_error}"
                ))
            })?;
            (lines, format!("Windows OCR ({native_error})"))
        }
    };
    Ok(Recognition {
        image: preview,
        lines,
        backend,
    })
}

fn windows_recognize(source: DynamicImage) -> crate::storage::Result<Vec<Line>> {
    unsafe { RoInitialize(RO_INIT_MULTITHREADED)? };
    let result = windows_ocr(source);
    unsafe { RoUninitialize() };
    result
}

async fn native(source: &DynamicImage, directory: &Path) -> crate::storage::Result<Vec<Line>> {
    let program = directory.join("ImageReader.exe");
    if !program.try_exists()? {
        return Err(io::Error::new(io::ErrorKind::NotFound, "ImageReader is missing").into());
    }
    let work = tempfile::tempdir()?;
    let id = uuid::Uuid::new_v4().simple().to_string();
    let input = work.path().join("input.png");
    source.save(&input)?;
    let mut image_arg = std::ffi::OsString::from("--image-path=");
    image_arg.push(input);
    let mut session_arg = std::ffi::OsString::from("--spark233-session-dir=");
    session_arg.push(work.path());
    let mut child = async_process::Command::new(program)
        .kill_on_drop(true)
        .current_dir(directory)
        .arg(format!("--spark233-session={id}"))
        .arg(session_arg)
        .arg(image_arg)
        .arg("--spark233-batch=true")
        .spawn()?;
    let pid = child.id();
    if !child.status().await?.success() {
        return Err(io::Error::other("ImageReader exited with an error").into());
    }
    let envelope: NativeResult = serde_json::from_reader(crate::screenshots::open_regular(
        &work.path().join("ocr.json"),
    )?)?;
    if envelope.protocol != 1
        || envelope.pid != pid
        || envelope.session_id != id
        || envelope.kind != "ocr"
        || (envelope.width, envelope.height) != (source.width(), source.height())
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "ImageReader returned an unrelated result",
        )
        .into());
    }
    envelope
        .lines
        .into_iter()
        .map(|line| {
            let parts = if line.characters.is_empty() {
                vec![line.line.clone()]
            } else {
                line.characters
            };
            let fragments = parts
                .into_iter()
                .map(|part| part.normalize(envelope.width as f32, envelope.height as f32))
                .collect::<io::Result<Vec<_>>>()?;
            Ok(Line {
                text: line.line.text,
                fragments,
            })
        })
        .collect()
}

#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct NativeResult {
    protocol: u32,
    pid: u32,
    session_id: String,
    kind: String,
    width: u32,
    height: u32,
    lines: Vec<NativeLine>,
}

#[derive(serde::Deserialize)]
struct NativeLine {
    #[serde(flatten)]
    line: NativeFragment,
    characters: Vec<NativeFragment>,
}

#[derive(Clone, serde::Deserialize)]
struct NativeFragment {
    text: String,
    #[serde(rename = "box")]
    points: [[f32; 2]; 4],
}

impl NativeFragment {
    fn normalize(self, width: f32, height: f32) -> io::Result<Fragment> {
        let [mut left, mut top] = self.points[0];
        let (mut right, mut bottom) = (left, top);
        for [x, y] in self.points {
            if !x.is_finite() || !y.is_finite() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "ImageReader returned invalid coordinates",
                ));
            }
            left = left.min(x);
            top = top.min(y);
            right = right.max(x);
            bottom = bottom.max(y);
        }
        let left = left.clamp(0., width) / width;
        let top = top.clamp(0., height) / height;
        let right = right.clamp(0., width) / width;
        let bottom = bottom.clamp(0., height) / height;
        Ok(Fragment {
            text: self.text,
            rect: [left, top, right - left, bottom - top],
        })
    }
}

pub fn preview(bytes: Vec<u8>) -> crate::storage::Result<Arc<gpui_kit::Image>> {
    let format = image::guess_format(&bytes)?;
    let preview = match format {
        image::ImageFormat::Png => gpui_kit::ImageFormat::Png,
        image::ImageFormat::Bmp => gpui_kit::ImageFormat::Bmp,
        image::ImageFormat::Jpeg => gpui_kit::ImageFormat::Jpeg,
        image::ImageFormat::WebP => gpui_kit::ImageFormat::Webp,
        image::ImageFormat::Tiff => gpui_kit::ImageFormat::Tiff,
        image::ImageFormat::Gif => gpui_kit::ImageFormat::Gif,
        _ => return Err(io::Error::other("Unsupported OCR image format").into()),
    };
    Ok(Arc::new(gpui_kit::Image::from_bytes(preview, bytes)))
}

fn windows_ocr(source: DynamicImage) -> crate::storage::Result<Vec<Line>> {
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .or_else(|_| {
            let languages = OcrEngine::AvailableRecognizerLanguages()?;
            OcrEngine::TryCreateFromLanguage(&languages.GetAt(0)?)
        })
        .map_err(|error| {
            io::Error::other(format!("No Windows OCR language could be opened: {error}"))
        })?;

    let edge = source.width().max(source.height());
    let max = OcrEngine::MaxImageDimension()?;
    // Match the existing Windows OCR input scaling for small screenshots.
    let scale = (if edge < 1000 { 2.0_f64 } else { 1.0_f64 }).min(f64::from(max) / f64::from(edge));
    let width = (f64::from(source.width()) * scale).round().max(1.) as u32;
    let height = (f64::from(source.height()) * scale).round().max(1.) as u32;
    let mut pixels = if (width, height) == (source.width(), source.height()) {
        source.into_rgba8()
    } else {
        source
            .resize_exact(width, height, FilterType::Triangle)
            .into_rgba8()
    };
    for pixel in pixels.pixels_mut() {
        pixel.0.swap(0, 2);
    }
    let writer = DataWriter::new()?;
    writer.WriteBytes(pixels.as_raw())?;
    let bitmap = SoftwareBitmap::CreateCopyWithAlphaFromBuffer(
        &writer.DetachBuffer()?,
        BitmapPixelFormat::Bgra8,
        width as i32,
        height as i32,
        BitmapAlphaMode::Ignore,
    )?;
    let result = engine.RecognizeAsync(&bitmap)?.join()?;
    let mut lines = Vec::new();
    for line in result.Lines()? {
        let mut fragments = Vec::new();
        for word in line.Words()? {
            let rect = word.BoundingRect()?;
            fragments.push(Fragment {
                text: word.Text()?.to_string(),
                rect: [
                    rect.X / width as f32,
                    rect.Y / height as f32,
                    rect.Width / width as f32,
                    rect.Height / height as f32,
                ],
            });
        }
        if !fragments.is_empty() {
            lines.push(Line {
                text: line.Text()?.to_string(),
                fragments,
            });
        }
    }
    Ok(lines)
}

#[cfg(test)]
mod tests {
    #[test]
    #[ignore = "requires an installed Windows OCR language and a rendered PNG fixture"]
    fn windows_reads_positioned_text_from_a_real_image() {
        let path = std::env::var_os("PANE_OCR_TEST_IMAGE").expect("PANE_OCR_TEST_IMAGE");
        let bytes = std::fs::read(path).unwrap();
        let lines = super::windows_recognize(image::load_from_memory(&bytes).unwrap()).unwrap();
        let result = super::Recognition {
            image: super::preview(bytes).unwrap(),
            lines,
            backend: "Windows OCR".to_owned(),
        };
        assert_eq!(result.text(), "OCR TEST\nSECOND");
        let first = &result.lines[0].fragments[0];
        let second = &result.lines[1].fragments[0];
        assert_eq!(first.text, "OCR");
        assert_eq!(result.selected_text((1, 2)), "TEST\nSECOND");
        assert!(first.rect[1] < second.rect[1]);
        assert!(
            result
                .lines
                .iter()
                .flat_map(|line| &line.fragments)
                .all(|word| {
                    let [x, y, width, height] = word.rect;
                    x >= 0.
                        && y >= 0.
                        && width > 0.
                        && height > 0.
                        && x + width <= 1.
                        && y + height <= 1.
                })
        );
        let data = tempfile::tempdir().unwrap();
        let recovered = tempfile::tempdir().unwrap();
        let backup = data.path().join("backup.sqlite3");
        let history = crate::ocr_history::archive(data.path(), &result).unwrap();
        crate::ocr_history::revise(data.path(), history, "Corrected text", &result.text()).unwrap();
        crate::ocr_history::revise(data.path(), history, &result.text(), &result.text()).unwrap();
        crate::ocr_history::backup(data.path(), &backup).unwrap();
        crate::ocr_history::restore(recovered.path(), &backup).unwrap();
        let restored = crate::ocr_history::load(recovered.path(), history).unwrap();
        assert_eq!(restored.original.text(), "OCR TEST\nSECOND");
        assert_eq!(restored.revisions, ["OCR TEST\nSECOND", "Corrected text"]);
        assert_eq!(restored.original.image.bytes, result.image.bytes);
    }

    #[test]
    #[ignore = "requires the pinned ImageReader runtime and a rendered PNG fixture"]
    fn native_reads_positioned_text_from_a_real_image() {
        use std::{
            future::Future,
            path::Path,
            sync::Arc,
            task::{Context, Poll, Wake, Waker},
        };
        struct Unpark(std::thread::Thread);
        impl Wake for Unpark {
            fn wake(self: Arc<Self>) {
                self.0.unpark();
            }
        }
        let directory = std::env::var_os("PANE_OCR_TEST_NATIVE").expect("PANE_OCR_TEST_NATIVE");
        let fixture = std::env::var_os("PANE_OCR_TEST_IMAGE").expect("PANE_OCR_TEST_IMAGE");
        let source = image::open(fixture).unwrap();
        let mut read = std::pin::pin!(super::native(&source, Path::new(&directory)));
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut cx = Context::from_waker(&waker);
        let lines = loop {
            match read.as_mut().poll(&mut cx) {
                Poll::Ready(value) => break value.unwrap(),
                Poll::Pending => std::thread::park(),
            }
        };
        let text = lines
            .iter()
            .map(|line| line.text.as_str())
            .collect::<Vec<_>>();
        assert_eq!(text, ["OCR TEST", "SECOND"]);
        assert!(lines[0].fragments[0].rect[1] < lines[1].fragments[0].rect[1]);
        assert!(lines.iter().all(|line| !line.fragments.is_empty()));
    }
}
