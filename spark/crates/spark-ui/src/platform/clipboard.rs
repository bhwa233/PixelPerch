use crate::clipboard::{Content, HTML, RTF};
use gpui_kit::Window;
use image::{DynamicImage, ImageFormat, codecs::bmp::BmpDecoder};
use std::io::Cursor;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::{io, ptr};
use windows_sys::Win32::Foundation::{CloseHandle, GlobalFree};
use windows_sys::Win32::Foundation::{HGLOBAL, HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::DataExchange::*;
use windows_sys::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows_sys::Win32::UI::Shell::{
    DROPFILES, DefSubclassProc, DragQueryFileW, RemoveWindowSubclass, SetWindowSubclass,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetWindowThreadProcessId, RegisterWindowMessageW, WM_CLIPBOARDUPDATE, WM_NCDESTROY,
};
use windows_sys::core::w;

const UNICODE_TEXT: u32 = 13; // CF_UNICODETEXT
const FILE_DROP: u32 = 15; // CF_HDROP
const BITMAP: u32 = 8; // CF_DIB
const BITMAP_V5: u32 = 17; // CF_DIBV5

pub fn sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

pub fn current_text() -> io::Result<Option<String>> {
    unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let _clipboard = OpenClipboardGuard;
        read_unicode_text()
    }
}

pub fn current_image() -> io::Result<Option<Vec<u8>>> {
    let png = format("PNG")?;
    unsafe {
        if OpenClipboard(ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let _clipboard = OpenClipboardGuard;
        if let Some(id) = [png, BITMAP_V5, BITMAP]
            .into_iter()
            .find(|&id| IsClipboardFormatAvailable(id) != 0)
        {
            let raw = read_buffer(id, |bytes| bytes.to_vec())?;
            drop(_clipboard);
            return encode_clipboard_image(id == png, raw).map(Some);
        }
        if IsClipboardFormatAvailable(FILE_DROP) != 0
            && let Some(path) = read_first_image_file()?
        {
            drop(_clipboard);
            let image = image::open(&path).map_err(io::Error::other)?;
            let mut encoded = Cursor::new(Vec::new());
            image
                .write_to(&mut encoded, ImageFormat::Png)
                .map_err(io::Error::other)?;
            return Ok(Some(encoded.into_inner()));
        }
        Ok(None)
    }
}

fn encode_clipboard_image(is_png: bool, raw: Vec<u8>) -> io::Result<Vec<u8>> {
    let image = if is_png {
        image::load_from_memory_with_format(&raw, ImageFormat::Png)
    } else {
        BmpDecoder::new_without_file_header(Cursor::new(raw)).and_then(DynamicImage::from_decoder)
    }
    .map_err(io::Error::other)?;
    let mut encoded = Cursor::new(Vec::new());
    image
        .write_to(&mut encoded, ImageFormat::Png)
        .map_err(io::Error::other)?;
    Ok(encoded.into_inner())
}

pub enum Event {
    Changed(u32),
    TaskbarCreated,
}

pub fn listen(window: &Window) -> io::Result<async_channel::Receiver<Event>> {
    struct Listener {
        events: async_channel::Sender<Event>,
        taskbar_created: u32,
    }

    unsafe extern "system" fn notify(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        data: usize,
    ) -> LRESULT {
        let listener = data as *mut Listener;
        match message {
            WM_CLIPBOARDUPDATE => unsafe {
                if GetClipboardOwner() != hwnd {
                    let _ = (*listener)
                        .events
                        .try_send(Event::Changed(GetClipboardSequenceNumber()));
                }
                0
            },
            WM_NCDESTROY => unsafe {
                RemoveClipboardFormatListener(hwnd);
                RemoveWindowSubclass(hwnd, Some(notify), id);
                drop(Box::from_raw(listener));
                DefSubclassProc(hwnd, message, wparam, lparam)
            },
            _ => unsafe {
                if message == (*listener).taskbar_created {
                    let _ = (*listener).events.try_send(Event::TaskbarCreated);
                }
                DefSubclassProc(hwnd, message, wparam, lparam)
            },
        }
    }

    let hwnd = super::hwnd(window);
    let (sender, events) = async_channel::unbounded();
    unsafe {
        let taskbar_created = RegisterWindowMessageW(w!("TaskbarCreated"));
        if taskbar_created == 0 {
            return Err(io::Error::last_os_error());
        }
        let listener = Box::into_raw(Box::new(Listener {
            events: sender,
            taskbar_created,
        }));
        if SetWindowSubclass(hwnd, Some(notify), 1, listener as usize) == 0 {
            drop(Box::from_raw(listener));
            return Err(io::Error::other("Could not attach clipboard listener"));
        }
        if AddClipboardFormatListener(hwnd) == 0 {
            let error = io::Error::last_os_error();
            RemoveWindowSubclass(hwnd, Some(notify), 1);
            drop(Box::from_raw(listener));
            return Err(error);
        }
    }
    Ok(events)
}

struct OpenClipboardGuard;

impl Drop for OpenClipboardGuard {
    fn drop(&mut self) {
        unsafe { CloseClipboard() };
    }
}

fn format(name: &str) -> io::Result<u32> {
    let wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
    let id = unsafe { RegisterClipboardFormatW(wide.as_ptr()) };
    if id == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(id)
    }
}

pub fn read(sequence: u32, exclusions: &[String]) -> io::Result<Option<(Content, Option<String>)>> {
    let exclude = format("ExcludeClipboardContentFromMonitorProcessing")?;
    let history = format("CanIncludeInClipboardHistory")?;
    let cloud = format("CanUploadToCloudClipboard")?;
    unsafe {
        if GetClipboardSequenceNumber() != sequence {
            return Ok(None);
        }
        if OpenClipboard(ptr::null_mut()) == 0 {
            return Err(io::Error::last_os_error());
        }
        let _clipboard = OpenClipboardGuard;
        if GetClipboardSequenceNumber() != sequence || IsClipboardFormatAvailable(exclude) != 0 {
            return Ok(None);
        }
        for marker in [history, cloud] {
            if IsClipboardFormatAvailable(marker) != 0 {
                // These DWORD markers are untrusted and fail closed when unreadable.
                let enabled = read_buffer(marker, |bytes| {
                    bytes
                        .first_chunk::<4>()
                        .is_some_and(|value| u32::from_le_bytes(*value) != 0)
                });
                if !matches!(enabled, Ok(true)) {
                    return Ok(None);
                }
            }
        }
        let program = source_program(GetClipboardOwner());
        if !exclusions.is_empty()
            && program
                .as_ref()
                .is_none_or(|program| exclusions.contains(&program.to_lowercase()))
        {
            return Ok(None);
        }
        if IsClipboardFormatAvailable(FILE_DROP) != 0 {
            return Ok(read_files()?.map(|content| (content, program)));
        }
        let png = format("PNG")?;
        if let Some(id) = [png, BITMAP_V5, BITMAP]
            .into_iter()
            .find(|&id| IsClipboardFormatAvailable(id) != 0)
        {
            let raw = read_buffer(id, |bytes| bytes.to_vec())?;
            drop(_clipboard);
            return Ok(Some((
                Content::Image(encode_clipboard_image(id == png, raw)?),
                program,
            )));
        }
        let Some(text) = read_unicode_text()? else {
            return Ok(None);
        };
        Ok(Some((
            Content::Text {
                plain: text,
                html: read_terminated(HTML)?,
                rtf: read_terminated(RTF)?,
            },
            program,
        )))
    }
}

fn read_unicode_text() -> io::Result<Option<String>> {
    if unsafe { IsClipboardFormatAvailable(UNICODE_TEXT) } == 0 {
        return Ok(None);
    }
    read_buffer(UNICODE_TEXT, |bytes| {
        let wide: Vec<_> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .copied()
            .map(u16::from_le_bytes)
            .take_while(|&word| word != 0)
            .collect();
        String::from_utf16_lossy(&wide)
    })
    .map(Some)
}

fn source_program(owner: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0;
        if GetWindowThreadProcessId(owner, &mut pid) == 0 {
            return None;
        }
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if process.is_null() {
            return None;
        }
        // The documented Windows extended path maximum is 32,767 UTF-16 code units.
        let mut path = vec![0u16; 32_768];
        let mut length = path.len() as u32;
        let found = QueryFullProcessImageNameW(process, 0, path.as_mut_ptr(), &mut length) != 0;
        CloseHandle(process);
        if !found {
            return None;
        }
        let path = String::from_utf16_lossy(&path[..length as usize]);
        Path::new(&path)
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
    }
}

fn read_first_image_file() -> io::Result<Option<std::path::PathBuf>> {
    unsafe {
        let drop = GetClipboardData(FILE_DROP);
        if drop.is_null() {
            return Ok(None);
        }
        let count = DragQueryFileW(drop, u32::MAX, ptr::null_mut(), 0);
        for index in 0..count {
            let length = DragQueryFileW(drop, index, ptr::null_mut(), 0);
            let mut path = vec![0u16; length as usize + 1];
            let copied = DragQueryFileW(drop, index, path.as_mut_ptr(), length + 1);
            if copied == length {
                let candidate =
                    std::path::PathBuf::from(String::from_utf16_lossy(&path[..length as usize]));
                if crate::notes::is_image_attachment(&candidate) && candidate.is_file() {
                    return Ok(Some(candidate));
                }
            }
        }
        Ok(None)
    }
}

fn read_files() -> io::Result<Option<Content>> {
    unsafe {
        let drop = GetClipboardData(FILE_DROP);
        if drop.is_null() {
            return Err(io::Error::last_os_error());
        }
        let count = DragQueryFileW(drop, u32::MAX, ptr::null_mut(), 0);
        if count == 0 {
            return Ok(None);
        }
        let mut display = String::new();
        let mut paths = Vec::new();
        for index in 0..count {
            let length = DragQueryFileW(drop, index, ptr::null_mut(), 0);
            let mut path = vec![0u16; length as usize + 1];
            let copied = DragQueryFileW(drop, index, path.as_mut_ptr(), length + 1);
            if copied == 0 || copied != length {
                return Err(io::Error::other(
                    "Windows could not read a copied file path",
                ));
            }
            if index != 0 {
                display.push_str("\r\n");
            }
            display.push_str(&String::from_utf16_lossy(&path[..length as usize]));
            paths.extend(path.into_iter().flat_map(u16::to_le_bytes));
        }
        paths.extend(0u16.to_le_bytes());
        Ok(Some(Content::Files { display, paths }))
    }
}

fn read_terminated(name: &str) -> io::Result<Option<Vec<u8>>> {
    let id = format(name)?;
    unsafe {
        if IsClipboardFormatAvailable(id) == 0 {
            return Ok(None);
        }
    }
    read_buffer(id, |bytes| {
        let length = bytes
            .iter()
            .position(|&byte| byte == 0)
            .unwrap_or(bytes.len());
        let mut data_bytes = bytes[..length].to_vec();
        data_bytes.push(0);
        data_bytes
    })
    .map(Some)
}

fn read_buffer<T>(id: u32, copy: impl FnOnce(&[u8]) -> T) -> io::Result<T> {
    unsafe {
        let data = GetClipboardData(id);
        if data.is_null() {
            return Err(io::Error::last_os_error());
        }
        let address = GlobalLock(data).cast::<u8>();
        if address.is_null() {
            return Err(io::Error::last_os_error());
        }
        let bytes = std::slice::from_raw_parts(address, GlobalSize(data));
        let result = copy(bytes);
        GlobalUnlock(data);
        Ok(result)
    }
}

struct FormatBuffer(HGLOBAL);

impl FormatBuffer {
    fn new(bytes: &[u8]) -> io::Result<Self> {
        unsafe {
            let data = Self(GlobalAlloc(GMEM_MOVEABLE, bytes.len()));
            if data.0.is_null() {
                return Err(io::Error::last_os_error());
            }
            let buffer = GlobalLock(data.0).cast::<u8>();
            if buffer.is_null() {
                return Err(io::Error::last_os_error());
            }
            ptr::copy_nonoverlapping(bytes.as_ptr(), buffer, bytes.len());
            GlobalUnlock(data.0);
            Ok(data)
        }
    }
}

impl Drop for FormatBuffer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { GlobalFree(self.0) };
        }
    }
}

pub struct Paste(Vec<(u32, Vec<u8>)>);

pub fn prepare(content: Content) -> io::Result<Paste> {
    let mut formats = Vec::new();
    match content {
        Content::Text { plain, html, rtf } => {
            let unicode: Vec<u8> = plain
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            formats.push((UNICODE_TEXT, unicode));
            for (name, data) in [(HTML, html), (RTF, rtf)] {
                if let Some(data) = data {
                    formats.push((format(name)?, data));
                }
            }
        }
        Content::Files { paths, .. } => {
            // DROPFILES contains five 32-bit fields, followed by the UTF-16 path list.
            let payload: Vec<u8> = [size_of::<DROPFILES>() as u32, 0, 0, 0, 1]
                .into_iter()
                .flat_map(u32::to_le_bytes)
                .chain(paths)
                .collect();
            formats.push((FILE_DROP, payload));
            // Replaying a history entry copies the originals even if the source used Cut.
            formats.push((format("Preferred DropEffect")?, 1u32.to_le_bytes().to_vec()));
        }
        Content::Image(png) => {
            let image = image::load_from_memory_with_format(&png, ImageFormat::Png)
                .map_err(io::Error::other)?
                .into_rgb8();
            let mut bmp = Cursor::new(Vec::new());
            DynamicImage::ImageRgb8(image)
                .write_to(&mut bmp, ImageFormat::Bmp)
                .map_err(io::Error::other)?;
            // CF_DIB begins at the bitmap information header, past BITMAPFILEHEADER.
            formats.push((BITMAP, bmp.into_inner().split_off(14)));
            formats.push((format("PNG")?, png));
        }
    }
    Ok(Paste(formats))
}

pub fn write_text(window: &Window, text: String) -> io::Result<()> {
    let content = prepare(Content::Text {
        plain: text,
        html: None,
        rtf: None,
    })?;
    write(window, content)
}

pub fn save_image_dialog(source: &Path, name: &str) -> io::Result<()> {
    let library = std::env::current_exe()?.with_file_name("Pane.Native.dll");
    let library = unsafe { libloading::Library::new(library) }.map_err(io::Error::other)?;
    let save = unsafe {
        library.get::<unsafe extern "C" fn(*const u16, *const u16) -> i32>(b"PaneClipSaveDialog\0")
    }
    .map_err(io::Error::other)?;
    let source: Vec<_> = source.as_os_str().encode_wide().chain([0]).collect();
    let name: Vec<_> = name.encode_utf16().chain([0]).collect();
    match unsafe { save(source.as_ptr(), name.as_ptr()) } {
        1 | 2 => Ok(()),
        _ => Err(io::Error::other("Could not save the clipboard image")),
    }
}

pub fn write(window: &Window, paste: Paste) -> io::Result<()> {
    let formats: Vec<_> = paste
        .0
        .into_iter()
        .map(|(id, data)| Ok((id, FormatBuffer::new(&data)?)))
        .collect::<io::Result<_>>()?;
    unsafe {
        if OpenClipboard(super::hwnd(window)) == 0 {
            return Err(io::Error::last_os_error());
        }
        let _clipboard = OpenClipboardGuard;
        if EmptyClipboard() == 0 {
            return Err(io::Error::last_os_error());
        }
        for (id, mut data) in formats {
            if SetClipboardData(id, data.0).is_null() {
                return Err(io::Error::last_os_error());
            }
            data.0 = ptr::null_mut();
        }
    }
    Ok(())
}
