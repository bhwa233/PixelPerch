//! Local Named Pipe IPC server & parent-process watcher for running
//! `spark-ui.exe` as a managed companion of `pixelperch.exe`.

use std::ffi::OsStr;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::null_mut;

use serde::Deserialize;
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_PIPE_CONNECTED, GetLastError, INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Storage::FileSystem::{PIPE_ACCESS_DUPLEX, FlushFileBuffers};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE, PIPE_TYPE_BYTE,
    PIPE_WAIT, PIPE_REJECT_REMOTE_CLIENTS, GetNamedPipeClientProcessId,
};
use windows_sys::Win32::System::Threading::{
    INFINITE, OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

use crate::settings::ThemeMode;
#[path = "../../../../../src/settings/protocol.rs"]
pub(super) mod settings_protocol;
use settings_protocol::{Request, Response};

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
    SetTheme {
        mode: ThemeMode,
        #[serde(default)]
        tint: Option<[u8; 3]>,
        #[serde(default)]
        accent: Option<[u8; 3]>,
        #[serde(default)]
        solid: bool,
    },
    Settings {
        request: Request,
        #[serde(skip)]
        reply: Option<std::sync::mpsc::Sender<Response>>,
    },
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
        .spawn(move || serve_pipe_at(&pipe_name(), parent_pid, ipc_tx));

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

fn serve_pipe_at(name: &str, parent: Option<u32>, tx: async_channel::Sender<IpcCommand>) {
    let wide: Vec<u16> = OsStr::new(name)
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
                PIPE_ACCESS_DUPLEX,
                PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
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
        let mut reader = BufReader::new(file);
        let mut quit = false;
        loop {
            let mut line = String::new();
            // Limit commands before parsing; never accept an unbounded settings payload.
            let read = Read::by_ref(&mut reader).take(1024 * 1024).read_line(&mut line);
            if !matches!(read, Ok(n) if n > 0) || !line.ends_with('\n') { break; }
            let trimmed = line.trim();
            if trimmed.is_empty() { continue; }
            if let Ok(mut cmd) = serde_json::from_str::<IpcCommand>(trimmed) {
                let response = if let IpcCommand::Settings { reply, .. } = &mut cmd {
                    // Only the managing PixelPerch process may read or edit settings.
                    let mut client = 0;
                    if unsafe { GetNamedPipeClientProcessId(handle, &mut client) } == 0
                        || Some(client) != parent { break; }
                    let (tx, rx) = std::sync::mpsc::channel();
                    *reply = Some(tx);
                    Some(rx)
                } else { None };
                if matches!(cmd, IpcCommand::Quit) { quit = true; }
                if tx.send_blocking(cmd).is_err() { quit = true; break; }
                if let Some(rx) = response {
                    let result = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap_or_else(|_| Response { status: Some("Settings request timed out".into()), error: Some("Settings request timed out".into()), ..Response::default() });
                    // One write per frame. Tiny JSON writes leave gaps that make
                    // the native client's availability checks sleep between tokens.
                    let Ok(mut frame) = serde_json::to_vec(&result) else { break };
                    frame.push(b'\n');
                    if reader.get_mut().write_all(&frame).is_err() { break; }
                    // File::flush does not drain a pipe. Keep the final chunk alive
                    // until the client has read it, including large Unicode snapshots.
                    unsafe { FlushFileBuffers(reader.get_ref().as_raw_handle()); }
                    break;
                }
            }
            if quit { break; }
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
    fn settings_requests_receive_a_reply_over_a_real_isolated_pipe() {
        use std::fs::OpenOptions;
        let name = format!(r"\\.\pipe\PixelPerch.Settings.Test.{}.{}", std::process::id(), uuid::Uuid::new_v4());
        let (tx, rx) = async_channel::unbounded();
        let endpoint = name.clone();
        let server = std::thread::spawn(move || serve_pipe_at(&endpoint, Some(std::process::id()), tx));
        let handler = std::thread::spawn(move || {
            match rx.recv_blocking().unwrap() {
                IpcCommand::Settings { request, reply: Some(reply) } => {
                    assert_eq!(request.id, "draft.sync_device");
                    assert_eq!(request.value, "测试设备");
                    reply.send(Response { status: Some("已保存".repeat(8000)), ..Response::default() }).unwrap();
                }
                _ => panic!("expected a settings request"),
            }
            assert!(matches!(rx.recv_blocking().unwrap(), IpcCommand::Quit));
        });
        let connect = || {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
            loop {
                match OpenOptions::new().read(true).write(true).open(&name) {
                    Ok(file) => break file,
                    Err(_) if std::time::Instant::now() < until => std::thread::sleep(std::time::Duration::from_millis(10)),
                    Err(error) => panic!("test pipe: {error}"),
                }
            }
        };
        let mut client = connect();
        client.write_all("{\"cmd\":\"settings\",\"request\":{\"id\":\"draft.sync_device\",\"value\":\"测试设备\",\"chinese\":true}}\n".as_bytes()).unwrap();
        let mut reader = BufReader::new(client);
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        let response: Response = serde_json::from_str(&line).unwrap();
        assert_eq!(response.status, Some("已保存".repeat(8000)));
        drop(reader);
        connect().write_all(b"{\"cmd\":\"quit\"}\n").unwrap();
        handler.join().unwrap();
        server.join().unwrap();
    }

    #[test]
    fn ipc_commands_deserialize_expected_json_lines() {
        let command: IpcCommand = serde_json::from_str(r#"{"cmd":"settings","request":{"id":"hotkey.launcher","value":"Ctrl+Alt+K","chinese":true}}"#).unwrap();
        assert!(matches!(command, IpcCommand::Settings { request, reply: None } if request.id == "hotkey.launcher" && request.chinese));
        assert!(matches!(
            serde_json::from_str::<IpcCommand>(r#"{"cmd":"open_launcher"}"#).unwrap(),
            IpcCommand::OpenLauncher
        ));
        assert!(matches!(
            serde_json::from_str::<IpcCommand>(r#"{"cmd":"set_theme","mode":"dark"}"#).unwrap(),
            IpcCommand::SetTheme {
                mode: ThemeMode::Dark, tint: None, accent: None, solid: false
            }
        ));
        assert!(matches!(
            serde_json::from_str::<IpcCommand>(r#"{"cmd":"set_theme","mode":"light","tint":[241,242,243],"accent":[22,33,44],"solid":true}"#).unwrap(),
            IpcCommand::SetTheme { mode: ThemeMode::Light, tint: Some([241,242,243]), accent: Some([22,33,44]), solid: true }
        ));
        assert!(matches!(
            serde_json::from_str::<IpcCommand>(r#"{"cmd":"quit"}"#).unwrap(),
            IpcCommand::Quit
        ));
    }
}
