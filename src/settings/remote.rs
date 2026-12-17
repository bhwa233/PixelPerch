//! Bounded, asynchronous requests to the companion; never wait on the UI thread.

use std::fs::OpenOptions;
use std::io::{Read, Write};
use std::os::windows::io::AsRawHandle;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Pipes::PeekNamedPipe;
use super::protocol::{Request, Response};

pub fn request(request: Request) -> Receiver<Result<Response, String>> {
    let (tx, rx) = channel();
    crate::net::spawn("settings-request", move || {
        let _ = tx.send(exchange(request).map_err(|e| e.to_string()));
    });
    rx
}

fn exchange(request: Request) -> Result<Response, Box<dyn std::error::Error>> {
    let until = Instant::now() + Duration::from_secs(2);
    let mut pipe = loop {
        match OpenOptions::new().read(true).write(true).open(crate::companion::pipe_name()) {
            Ok(pipe) => break pipe,
            Err(error) if Instant::now() < until && matches!(error.raw_os_error(), Some(2 | 231)) => std::thread::sleep(Duration::from_millis(50)),
            Err(error) => return Err(error.into()),
        }
    };
    let message = serde_json::json!({"cmd": "settings", "request": request});
    serde_json::to_writer(&mut pipe, &message)?;
    pipe.write_all(b"\n")?;
    pipe.flush()?;
    let deadline = Instant::now() + Duration::from_secs(12);
    let mut bytes = Vec::new();
    while Instant::now() < deadline {
        let mut available = 0;
        unsafe { PeekNamedPipe(HANDLE(pipe.as_raw_handle()), None, 0, None, Some(&mut available), None)?; }
        if available == 0 {
            std::thread::sleep(Duration::from_millis(25));
            continue;
        }
        let mut buf = [0; 4096];
        let count = pipe.read(&mut buf[..(available as usize).min(4096)])?;
        if count == 0 { break; }
        bytes.extend_from_slice(&buf[..count]);
        if bytes.len() > 1024 * 1024 { return Err("settings response is too large".into()); }
        if bytes.contains(&b'\n') { return Ok(serde_json::from_slice(&bytes)?); }
    }
    Err("settings request timed out".into())
}
