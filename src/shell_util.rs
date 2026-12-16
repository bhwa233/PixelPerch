//! Shared OS, clipboard, drag-out, shell and time helpers used across panels
//! and windows.

use std::time::{SystemTime, UNIX_EPOCH};

use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::GetTickCount64;
use windows::Win32::UI::Shell::{
    BHID_EnumItems, IEnumShellItems, IShellItem, SHCreateItemFromParsingName, SHGetIDListFromObject,
    SHOpenFolderAndSelectItems, SIGDN, SIGDN_NORMALDISPLAY, SIGDN_PARENTRELATIVEPARSING,
};
use windows::core::{HSTRING, Result, w};

use crate::i18n::{tr, trf};
use crate::log;
use crate::taskbar::pins::valid_app_id;

/// How long a destructive button waits for the confirming second click.
const CLEAR_CONFIRM_MS: u64 = 3000;

/// Short "how long ago" for a card footer.
pub fn relative_time(now_ms: i64, at_ms: i64) -> String {
    let s = (now_ms - at_ms).max(0) / 1000;
    match s {
        0..60 => tr("now").into(),
        60..3600 => trf("{}m", &[&(s / 60)]),
        3600..86_400 => trf("{}h", &[&(s / 3600)]),
        _ => trf("{}d", &[&(s / 86_400)]),
    }
}

/// The bin clears only on a second click made soon after the first.
pub fn clear_confirmed(armed_at: Option<u64>, now: u64) -> bool {
    armed_at.is_some_and(|t| now.saturating_sub(t) <= CLEAR_CONFIRM_MS)
}

pub fn now_unix_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

pub fn tick_ms() -> u64 {
    unsafe { GetTickCount64() }
}

/// A path's last part, and the folder it is in.
pub fn split_path(path: &str) -> (&str, &str) {
    path.rsplit_once('\\').map_or((path, ""), |(dir, name)| (name, dir))
}

fn name_of(item: &IShellItem, kind: SIGDN) -> Option<String> {
    unsafe {
        let p = item.GetDisplayName(kind).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.filter(|s| !s.is_empty())
    }
}

/// Every app in Windows' Applications folder (what Start lists), as
/// (display name, AppUserModelID). Call with COM started on this thread.
pub fn app_list() -> Vec<(String, String)> {
    let load = || -> Result<Vec<(String, String)>> {
        let mut out = Vec::new();
        unsafe {
            let folder: IShellItem = SHCreateItemFromParsingName(w!("shell:AppsFolder"), None)?;
            let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems)?;
            loop {
                let mut next = [None];
                let mut got = 0;
                items.Next(&mut next, Some(&mut got))?;
                let Some(item) = next[0].take().filter(|_| got == 1) else { break };
                let both = (name_of(&item, SIGDN_NORMALDISPLAY), name_of(&item, SIGDN_PARENTRELATIVEPARSING));
                if let (Some(name), Some(id)) = both {
                    if valid_app_id(&id) {
                        out.push((name, id));
                    }
                }
            }
        }
        Ok(out)
    };
    match load() {
        Ok(list) => list,
        Err(e) => {
            log::debug(&format!("listing apps failed: {e}"));
            Vec::new()
        }
    }
}

/// Opens the folder `path` is in, with it selected.
pub fn show_in_folder(path: &str) {
    let shown = || -> Result<()> {
        unsafe {
            let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
            let list = SHGetIDListFromObject(&item)?;
            let done = SHOpenFolderAndSelectItems(list, None, 0);
            CoTaskMemFree(Some(list as *const _));
            done
        }
    };
    if let Err(e) = shown() {
        log::debug(&format!("showing a file in its folder failed: {e}"));
    }
}

/// Low-level Windows clipboard read/write primitives (UI thread only).
pub mod clip {
    use std::time::Duration;

    use windows::Win32::Foundation::{HANDLE, HGLOBAL, HWND};
    use windows::Win32::System::DataExchange::{
        CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
        RegisterClipboardFormatW, SetClipboardData,
    };
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock};
    use windows::Win32::System::Ole::{CF_DIB, CF_HDROP, CF_UNICODETEXT};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    use windows::core::{HSTRING, Result};

    const INTERNAL_FORMAT: &str = "PixelPerchInternal";
    const OPEN_TRIES: u32 = 3;
    const OPEN_RETRY_MS: u64 = 50;
    const DIB_HEADER: usize = 40;

    /// A `CF_HDROP` payload: a DROPFILES header then the wide paths, each
    /// null-terminated, with an extra null at the end.
    pub fn dropfiles_bytes(paths: &[String]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&20u32.to_le_bytes()); // pFiles
        b.extend_from_slice(&[0; 8]); // pt
        b.extend_from_slice(&0u32.to_le_bytes()); // fNC
        b.extend_from_slice(&1u32.to_le_bytes()); // fWide
        for p in paths {
            for u in p.encode_utf16().chain([0]) {
                b.extend_from_slice(&u.to_le_bytes());
            }
        }
        b.extend_from_slice(&[0, 0]);
        b
    }

    /// A bottom-up 32-bit `CF_DIB` (BITMAPINFOHEADER + rows) from top-down BGRA.
    pub fn dib_from_bgra(w: u32, h: u32, bgra: &[u8]) -> Vec<u8> {
        let stride = w as usize * 4;
        let mut d = Vec::with_capacity(DIB_HEADER + stride * h as usize);
        d.extend_from_slice(&(DIB_HEADER as u32).to_le_bytes());
        d.extend_from_slice(&(w as i32).to_le_bytes());
        d.extend_from_slice(&(h as i32).to_le_bytes());
        d.extend_from_slice(&1u16.to_le_bytes()); // planes
        d.extend_from_slice(&32u16.to_le_bytes()); // bit count
        d.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        d.extend_from_slice(&((stride * h as usize) as u32).to_le_bytes());
        d.extend_from_slice(&[0; 16]);
        for row in bgra.chunks_exact(stride).rev() {
            d.extend_from_slice(row);
        }
        d
    }

    /// The paths in a `CF_HDROP` payload.
    pub fn files_in(drop: HDROP) -> Vec<String> {
        unsafe {
            let n = DragQueryFileW(drop, u32::MAX, None);
            let one = |i: u32| {
                let len = DragQueryFileW(drop, i, None) as usize;
                let mut buf = vec![0u16; len + 1];
                DragQueryFileW(drop, i, Some(&mut buf));
                String::from_utf16_lossy(&buf[..len])
            };
            (0..n).map(one).collect()
        }
    }

    fn format(name: &str) -> u32 {
        unsafe { RegisterClipboardFormatW(&HSTRING::from(name)) }
    }

    fn open(hwnd: HWND) -> bool {
        for i in 0..OPEN_TRIES {
            if unsafe { OpenClipboard(Some(hwnd)) }.is_ok() {
                return true;
            }
            if i + 1 < OPEN_TRIES {
                std::thread::sleep(Duration::from_millis(OPEN_RETRY_MS));
            }
        }
        false
    }

    fn bytes_of(fmt: u32) -> Option<Vec<u8>> {
        unsafe {
            let h = GetClipboardData(fmt).ok()?;
            let g = HGLOBAL(h.0);
            let size = GlobalSize(g);
            let p = GlobalLock(g) as *const u8;
            if p.is_null() {
                return None;
            }
            let out = std::slice::from_raw_parts(p, size).to_vec();
            let _ = GlobalUnlock(g);
            Some(out)
        }
    }

    /// The text on the clipboard, for pasting into fields.
    pub fn read_text(hwnd: HWND) -> Option<String> {
        if !open(hwnd) {
            return None;
        }
        let out = unsafe { IsClipboardFormatAvailable(CF_UNICODETEXT.0 as u32) }.ok().and_then(|_| {
            let b = bytes_of(CF_UNICODETEXT.0 as u32)?;
            let wide: Vec<u16> = b.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).take_while(|&u| u != 0).collect();
            Some(String::from_utf16_lossy(&wide))
        });
        unsafe {
            let _ = CloseClipboard();
        }
        out
    }

    fn set(fmt: u32, data: &[u8]) -> Result<()> {
        unsafe {
            let g = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1))?;
            let p = GlobalLock(g) as *mut u8;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
                let _ = GlobalUnlock(g);
            }
            SetClipboardData(fmt, Some(HANDLE(g.0)))?;
            Ok(())
        }
    }

    /// What to put on the clipboard.
    pub enum Payload<'a> {
        Text(&'a str),
        Files(&'a [String]),
        Image { png: &'a [u8], dib: &'a [u8] },
    }

    /// Replaces the clipboard with `p`.
    pub fn write(hwnd: HWND, p: Payload) -> Result<()> {
        if !open(hwnd) {
            return Err(windows::core::Error::from_thread());
        }
        let res = (|| unsafe {
            EmptyClipboard()?;
            match p {
                Payload::Text(t) => {
                    let wide: Vec<u8> = t.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect();
                    set(CF_UNICODETEXT.0 as u32, &wide)?;
                }
                Payload::Files(f) => set(CF_HDROP.0 as u32, &dropfiles_bytes(f))?,
                Payload::Image { png, dib } => {
                    set(format("PNG"), png)?;
                    set(CF_DIB.0 as u32, dib)?;
                }
            }
            set(format(INTERNAL_FORMAT), &[0])
        })();
        unsafe {
            let _ = CloseClipboard();
        }
        res
    }
}

/// Dragging files or text out of the island (e.g. File Shelf) into another app.
pub mod dragout {
    use std::sync::atomic::{AtomicBool, Ordering};

    use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, DRAGDROP_S_USEDEFAULTCURSORS, HGLOBAL, S_OK};
    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, IDataObject, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL};
    use windows::Win32::System::DataExchange::RegisterClipboardFormatW;
    use windows::Win32::System::Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock};
    use windows::Win32::System::Ole::{
        CF_HDROP, CF_UNICODETEXT, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_MOVE, DoDragDrop, IDropSource, IDropSource_Impl,
    };
    use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
    use windows::Win32::UI::Shell::{CFSTR_PREFERREDDROPEFFECT, SHCreateDataObject};
    use windows::core::{BOOL, HRESULT, Result, implement};

    use super::clip::dropfiles_bytes;

    /// Moved where that is possible; a chat or a web page still gets its copy.
    pub const MOVE: DROPEFFECT = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0);

    static RUNNING: AtomicBool = AtomicBool::new(false);

    /// Whether the drag going on is one of ours.
    pub fn running() -> bool {
        RUNNING.load(Ordering::Relaxed)
    }

    pub enum DragPayload<'a> {
        Text(&'a str),
        Files(&'a [String]),
    }

    #[implement(IDropSource)]
    struct Source;

    impl IDropSource_Impl for Source_Impl {
        fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
            if escape.as_bool() {
                DRAGDROP_S_CANCEL
            } else if keys.0 & MK_LBUTTON.0 == 0 {
                DRAGDROP_S_DROP
            } else {
                S_OK
            }
        }

        fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }

    fn global(data: &[u8]) -> Result<HGLOBAL> {
        unsafe {
            let g = GlobalAlloc(GMEM_MOVEABLE, data.len().max(1))?;
            let p = GlobalLock(g) as *mut u8;
            if !p.is_null() {
                std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
                let _ = GlobalUnlock(g);
            }
            Ok(g)
        }
    }

    fn put(obj: &IDataObject, format: u16, data: &[u8]) -> Result<()> {
        let fmt = FORMATETC {
            cfFormat: format,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        let medium = STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: global(data)? },
            pUnkForRelease: std::mem::ManuallyDrop::new(None),
        };
        unsafe { obj.SetData(&fmt, &medium, true) }
    }

    fn data(p: DragPayload, allowed: DROPEFFECT) -> Result<IDataObject> {
        unsafe {
            let obj: IDataObject = SHCreateDataObject(None, None, None)?;
            match p {
                DragPayload::Text(t) => {
                    let wide: Vec<u8> = t.encode_utf16().chain([0]).flat_map(|u| u.to_le_bytes()).collect();
                    put(&obj, CF_UNICODETEXT.0, &wide)?;
                }
                DragPayload::Files(f) => put(&obj, CF_HDROP.0, &dropfiles_bytes(f))?,
            }
            let want = if allowed.0 & DROPEFFECT_MOVE.0 != 0 { DROPEFFECT_MOVE } else { DROPEFFECT_COPY };
            put(&obj, RegisterClipboardFormatW(CFSTR_PREFERREDDROPEFFECT) as u16, &want.0.to_le_bytes())?;
            Ok(obj)
        }
    }

    pub fn drag(p: DragPayload, allowed: DROPEFFECT) -> Result<Option<DROPEFFECT>> {
        unsafe {
            let obj = data(p, allowed)?;
            let source: IDropSource = Source.into();
            let mut effect = DROPEFFECT(0);
            RUNNING.store(true, Ordering::Relaxed);
            let done = DoDragDrop(&obj, &source, allowed, &mut effect);
            RUNNING.store(false, Ordering::Relaxed);
            done.ok()?;
            Ok((done == DRAGDROP_S_DROP).then_some(effect))
        }
    }
}
