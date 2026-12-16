use chrono::{DateTime, Utc};
use std::{
    cell::RefCell,
    ffi::OsString,
    io,
    os::windows::ffi::OsStringExt,
    path::{Path, PathBuf},
    ptr::null,
    sync::Arc,
};
use windows::core::PCWSTR;
use windows_sys::Win32::{
    Foundation::{CloseHandle, HANDLE},
    System::Threading::{CreateEventW, SetEvent},
};

// Use the original launcher settings' default file page size and IPC timeout.
pub const PAGE_SIZE: i32 = 8;
const QUERY_TIMEOUT_MS: u32 = 3000;

#[derive(Clone)]
pub struct Hit {
    pub path: PathBuf,
    pub name: OsString,
    pub folder: bool,
    pub bytes: Option<u64>,
    pub modified: Option<DateTime<Utc>>,
}

pub struct Page {
    pub hits: Vec<Hit>,
    pub total: i32,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Category {
    #[default]
    All,
    Folders,
    Documents,
    Images,
    Audio,
    Video,
    Archives,
    Programs,
}

impl Category {
    pub const OPTIONS: [Self; 8] = [
        Self::All,
        Self::Folders,
        Self::Documents,
        Self::Images,
        Self::Audio,
        Self::Video,
        Self::Archives,
        Self::Programs,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::All => crate::i18n::tr("全部文件", "All files"),
            Self::Folders => crate::i18n::tr("文件夹", "Folders"),
            Self::Documents => crate::i18n::tr("文档", "Documents"),
            Self::Images => crate::i18n::tr("图片", "Images"),
            Self::Audio => crate::i18n::tr("音频", "Audio"),
            Self::Video => crate::i18n::tr("视频", "Video"),
            Self::Archives => crate::i18n::tr("压缩包", "Archives"),
            Self::Programs => crate::i18n::tr("程序", "Programs"),
        }
    }

    fn query(self, text: &str) -> String {
        let filter = match self {
            Self::All => return text.to_owned(),
            Self::Folders => "folder:",
            Self::Documents => {
                "file: ext:doc;docx;odt;rtf;wps;pages;xls;xlsx;xlsm;csv;ods;et;numbers;ppt;pptx;odp;dps;key;pdf;txt;md;markdown;log;json;xml;yaml;yml;toml;ini;cfg;conf;c;cpp;h;hpp;cs;js;mjs;ts;tsx;jsx;py;java;go;rs;rb;php;html;htm;css;scss;sql;sh;ps1;bat;cmd"
            }
            Self::Images => "file: ext:jpg;jpeg;png;gif;bmp;webp;svg;ico;tif;tiff;heic;avif;psd",
            Self::Audio => "file: ext:mp3;wav;flac;aac;m4a;ogg;wma;opus",
            Self::Video => "file: ext:mp4;mkv;mov;avi;wmv;flv;webm;m4v;m2ts",
            Self::Archives => "file: ext:zip;rar;7z;tar;gz;bz2;xz;tgz;iso;cab",
            Self::Programs => "file: ext:exe;msi;lnk;appx;msix",
        };
        format!("<{text}> {filter}")
    }
}

struct Event(usize);

impl Drop for Event {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0 as HANDLE) };
    }
}

#[derive(Clone)]
pub struct Search(Arc<Event>);

pub struct Cancel(Search);

impl Drop for Cancel {
    fn drop(&mut self) {
        unsafe { SetEvent(self.0.0.0 as HANDLE) };
    }
}

impl Search {
    pub fn new() -> io::Result<(Self, Cancel)> {
        let handle = unsafe { CreateEventW(null(), 1, 0, null()) };
        if handle.is_null() {
            return Err(io::Error::last_os_error());
        }
        let search = Self(Arc::new(Event(handle as usize)));
        Ok((search.clone(), Cancel(search)))
    }

    pub fn page(
        &self,
        query: &str,
        category: Category,
        modified: bool,
        offset: i32,
    ) -> crate::storage::Result<Page> {
        let exe = std::env::current_exe()?;
        let directory = exe
            .parent()
            .ok_or_else(|| io::Error::other("The Pane executable has no parent directory"))?;
        self.page_from(
            directory.join("Pane.Native.dll").as_path(),
            query,
            category,
            modified,
            offset,
        )
    }

    fn page_from(
        &self,
        dll: &Path,
        query: &str,
        category: Category,
        modified: bool,
        offset: i32,
    ) -> crate::storage::Result<Page> {
        if query.contains('\0') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "File search cannot contain a null character",
            )
            .into());
        }
        let query = category.query(query);
        let wide: Vec<_> = query.encode_utf16().chain([0]).collect();
        type Callback = unsafe extern "C" fn(*const u16, *const u16, i32, i64, i64);
        type Query = unsafe extern "C" fn(
            *const u16,
            i32,
            i32,
            i32,
            Callback,
            *mut i32,
            u32,
            HANDLE,
            *mut i32,
        ) -> i32;
        let library = unsafe { libloading::Library::new(dll) }?;
        let do_query: libloading::Symbol<'_, Query> =
            unsafe { library.get(b"PaneEverythingPage\0") }?;
        RESULTS.with_borrow_mut(Vec::clear);
        let mut total = 0;
        let mut version = [0; 5];
        let sort = if modified { 14 } else { 1 };
        // Native invokes the callback synchronously on this calling thread.
        let status = unsafe {
            do_query(
                wide.as_ptr(),
                offset,
                PAGE_SIZE,
                sort,
                receive,
                &mut total,
                QUERY_TIMEOUT_MS,
                self.0.0 as HANDLE,
                version.as_mut_ptr(),
            )
        };
        let hits = RESULTS.take();
        match status {
            1 => Ok(Page { hits, total }),
            0 => {
                Err(io::Error::new(io::ErrorKind::NotConnected, "Everything is not running").into())
            }
            -2 => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "Everything did not answer the file query",
            )
            .into()),
            -3 => Err(io::Error::new(io::ErrorKind::Interrupted, "File search canceled").into()),
            _ => Err(io::Error::other("Everything rejected the file query").into()),
        }
    }
}

thread_local! {
    static RESULTS: RefCell<Vec<Hit>> = const { RefCell::new(Vec::new()) };
}

unsafe extern "C" fn receive(
    name: *const u16,
    folder: *const u16,
    is_folder: i32,
    size: i64,
    modified: i64,
) {
    let wide_name = PCWSTR(name);
    let wide_folder = PCWSTR(folder);
    let name = OsString::from_wide(unsafe { wide_name.as_wide() });
    let path = PathBuf::from(OsString::from_wide(unsafe { wide_folder.as_wide() })).join(&name);
    let folder = is_folder != 0;
    let bytes = (!folder).then(|| u64::try_from(size).ok()).flatten();
    let modified = (modified > 0)
        .then_some(modified)
        .and_then(|ticks| DateTime::from_timestamp_micros(ticks / 10 - 11_644_473_600_000_000));
    RESULTS.with_borrow_mut(|rows| {
        rows.push(Hit {
            path,
            name,
            folder,
            bytes,
            modified,
        })
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires a running Everything index and the native Pane component"]
    fn installed_everything_returns_indexed_program_metadata() {
        let dll = PathBuf::from(std::env::var_os("PANE_TEST_NATIVE_DLL").unwrap());
        let (search, _cancel) = Search::new().unwrap();
        let page = search
            .page_from(
                &dll,
                "path:\"C:\\Program Files\\Everything\\\" exact:Everything.exe",
                Category::Programs,
                true,
                0,
            )
            .unwrap();
        assert!(page.total > 0);
        let hit = page
            .hits
            .iter()
            .find(|hit| {
                hit.path
                    .as_os_str()
                    .eq_ignore_ascii_case("C:\\Program Files\\Everything\\Everything.exe")
            })
            .unwrap();
        assert!(hit.bytes.is_some_and(|bytes| bytes > 0));
        assert!(hit.modified.is_some());
    }
}
