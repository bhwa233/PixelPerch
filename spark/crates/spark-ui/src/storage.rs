use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn is_transient_windows_lock(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5 | 32))
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("The file has no parent directory"))?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    let mut delay = Duration::from_millis(10);
    for attempt in 0..6 {
        match file.persist(path) {
            Ok(_) => return Ok(()),
            Err(persist) if attempt < 5 && is_transient_windows_lock(&persist.error) => {
                file = persist.file;
                std::thread::sleep(delay);
                delay *= 2;
            }
            Err(persist) => return Err(persist.error),
        }
    }
    unreachable!()
}

pub fn remove_file(path: &Path) -> io::Result<()> {
    let mut delay = Duration::from_millis(10);
    for attempt in 0..6 {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(error) if attempt < 5 && is_transient_windows_lock(&error) => {
                std::thread::sleep(delay);
                delay *= 2;
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

pub type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub fn data_directory() -> io::Result<PathBuf> {
    if let Some(directory) = std::env::var_os("PANE_RUST_DATA_DIR") {
        return Ok(PathBuf::from(directory));
    }
    std::env::var_os("LOCALAPPDATA")
        .map(|path| PathBuf::from(path).join("PaneRust"))
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "LOCALAPPDATA is not set"))
}
