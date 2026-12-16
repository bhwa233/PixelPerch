//! Local Named Pipe IPC server & parent-process watcher for running
//! `spark-ui.exe` as a managed companion of `pixelperch.exe`.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{FromRawHandle, OwnedHandle};
use std::ptr::null_mut;

use serde::Deserialize;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::PIPE_ACCESS_INBOUND;
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

use crate::settings::ThemeMode;

/// Commands sent from `pixelperch.exe` to `spark-ui.exe`, one JSON line per message.
#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub(crate) enum IpcCommand {
    OpenLauncher,
    OpenClipboard,
    OpenNotes,
    NewDesktopNote,
    OpenDictionary,
    OpenScreenshots,
    StartCapture,
    OpenSettings,
    OpenSyncSettings,
    OpenDesktopCards,
    SetTheme { mode: ThemeMode },
    Quit,
}

/// Per-user Named Pipe path so multiple Windows user sessions don't collide.
pub(crate) fn pipe_name() -> String {
    let scope: String = std::env::var("USERNAME")
        .unwrap_or_else(|_| "user".into())
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!(r"\\.\pipe\PixelPerch.SparkUI.{scope}")
}

/// Spawns the Named Pipe listener thread (and optional parent PID watcher).
pub(crate) fn start(parent_pid: Option<u32>) -> async_channel::Receiver<IpcCommand> {
    let (tx, rx) = async_channel::unbounded();

    let ipc_tx = tx.clone();
    let _ = std::thread::Builder::new()
        .name("spark-ipc".into())
        .spawn(move || serve_pipe(ipc_tx));

    if let Some(pid) = parent_pid.filter(|&p| p != 0) {
        let _ = std::thread::Builder::new()
            .name("spark-parent-watch".into())
            .spawn(move || watch_parent(pid, tx));
    }

    rx
}

fn watch_parent(pid: u32, tx: async_channel::Sender<IpcCommand>) {
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            let _ = tx.send_blocking(IpcCommand::Quit);
            return;
        }
        WaitForSingleObject(handle, INFINITE);
        CloseHandle(handle);
    }
    let _ = tx.send_blocking(IpcCommand::Quit);
}

fn serve_pipe(tx: async_channel::Sender<IpcCommand>) {
    let wide: Vec<u16> = OsStr::new(&pipe_name())
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();

    loop {
        if tx.is_closed() {
            break;
        }
        let handle = unsafe {
            CreateNamedPipeW(
                wide.as_ptr(),
                PIPE_ACCESS_INBOUND,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
                4,
                0,
                4096,
                0,
                null_mut(),
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            std::thread::sleep(std::time::Duration::from_millis(250));
            continue;
        }
        let connected = unsafe { ConnectNamedPipe(handle, null_mut()) != 0 }
            || unsafe { GetLastError() == ERROR_PIPE_CONNECTED };
        if !connected {
            unsafe { CloseHandle(handle) };
            continue;
        }
        // Wrap handle as std::fs::File to read UTF-8 JSON lines cleanly.
        let file = unsafe {
            let owned = OwnedHandle::from_raw_handle(handle as _);
            std::fs::File::from(owned)
        };
        let reader = BufReader::new(file);
        let mut quit = false;
        for line in reader.lines().map_while(Result::ok) {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            if let Ok(cmd) = serde_json::from_str::<IpcCommand>(trimmed) {
                if matches!(cmd, IpcCommand::Quit) {
                    quit = true;
                }
                if tx.send_blocking(cmd).is_err() {
                    quit = true;
                    break;
                }
            }
        }
        // OwnedHandle closes automatically when `reader` drops; disconnect first not needed after EOF.
        let _ = DisconnectNamedPipe;
        if quit {
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ipc_commands_deserialize_expected_json_lines() {
        assert!(matches!(
            serde_json::from_str::<IpcCommand>(r#"{"cmd":"open_launcher"}"#).unwrap(),
            IpcCommand::OpenLauncher
        ));
        assert!(matches!(
            serde_json::from_str::<IpcCommand>(r#"{"cmd":"set_theme","mode":"dark"}"#).unwrap(),
            IpcCommand::SetTheme {
                mode: ThemeMode::Dark
            }
        ));
        assert!(matches!(
            serde_json::from_str::<IpcCommand>(r#"{"cmd":"quit"}"#).unwrap(),
            IpcCommand::Quit
        ));
    }
}
