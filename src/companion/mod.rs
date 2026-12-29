//! Companion process manager & local Named Pipe IPC client for `spark-ui.exe`.
//!
//! `pixelperch.exe` owns the system tray, autostart, Notch and Dock, while
//! `spark-ui.exe` runs headless in `--managed-by-pixelperch` mode to provide
//! the GPUI floating panels (Launcher, Clipboard, Notes + Cards/Capsules,
//! Google Translation, Screenshots/Pins/OCR, and `own.bhwa233.com` Cloud Sync).
//!
//! A Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`) ensures
//! `spark-ui.exe` never lingers as an orphan if PixelPerch exits abnormally.

use std::fs::OpenOptions;
use std::io::Write;
use std::os::windows::io::AsRawHandle;
use std::path::PathBuf;
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation, SetInformationJobObject,
};

use crate::log;
use crate::net;

const RESTART_WINDOW: Duration = Duration::from_secs(60);
const MAX_RESTARTS_PER_WINDOW: u32 = 5;
const GRACEFUL_QUIT_MS: u64 = 1200;

/// Commands forwarded to `spark-ui.exe` over its per-session Named Pipe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CompanionCmd {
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
    Quit,
}

impl CompanionCmd {
    pub fn to_json_line(self) -> &'static str {
        match self {
            Self::OpenLauncher => "{\"cmd\":\"open_launcher\"}\n",
            Self::OpenClipboard => "{\"cmd\":\"open_clipboard\"}\n",
            Self::OpenNotes => "{\"cmd\":\"open_notes\"}\n",
            Self::NewDesktopNote => "{\"cmd\":\"new_desktop_note\"}\n",
            Self::OpenDictionary => "{\"cmd\":\"open_dictionary\"}\n",
            Self::OpenScreenshots => "{\"cmd\":\"open_screenshots\"}\n",
            Self::StartCapture => "{\"cmd\":\"start_capture\"}\n",
            Self::OpenSettings => "{\"cmd\":\"open_settings\"}\n",
            Self::OpenSyncSettings => "{\"cmd\":\"open_sync_settings\"}\n",
            Self::OpenDesktopCards => "{\"cmd\":\"open_desktop_cards\"}\n",
            Self::Quit => "{\"cmd\":\"quit\"}\n",
        }
    }
}

pub fn pipe_name() -> String {
    let scope: String = std::env::var("USERNAME")
        .unwrap_or_else(|_| "user".into())
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!(r"\\.\pipe\PixelPerch.SparkUI.{scope}")
}

fn companion_exe() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let candidate = exe.parent()?.join("spark-ui.exe");
    candidate.is_file().then_some(candidate)
}

fn create_kill_on_close_job() -> Option<HANDLE> {
    unsafe {
        let job = CreateJobObjectW(None, None).ok()?;
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
            size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )
        .is_err()
        {
            let _ = CloseHandle(job);
            return None;
        }
        Some(job)
    }
}

fn send_sync(line: &str, attempts: u32) -> bool {
    let pipe = pipe_name();
    for i in 0..attempts {
        if let Ok(mut file) = OpenOptions::new().write(true).open(&pipe) {
            if file.write_all(line.as_bytes()).is_ok() && file.flush().is_ok() {
                return true;
            }
        }
        if i + 1 < attempts {
            std::thread::sleep(Duration::from_millis(120));
        }
    }
    false
}

/// Owns the `spark-ui.exe` companion lifecycle on the UI thread.
pub struct Companion {
    tx: crate::events::EventSender,
    exe: Option<PathBuf>,
    job: Option<HANDLE>,
    child: Option<Child>,
    window_start: Instant,
    restarts: u32,
    theme: Option<String>,
}

impl Companion {
    /// Starts `spark-ui.exe` if present next to `pixelperch.exe`.
    pub fn start(tx: crate::events::EventSender) -> Self {
        let exe = companion_exe();
        let job = exe.as_ref().and_then(|_| create_kill_on_close_job());
        let mut host = Self {
            tx,
            exe,
            job,
            child: None,
            window_start: Instant::now(),
            restarts: 0,
            theme: None,
        };
        host.spawn_now();
        host
    }

    pub fn available(&self) -> bool {
        self.exe.is_some()
    }

    fn spawn_now(&mut self) {
        let Some(exe) = &self.exe else {
            return;
        };
        let parent_pid = std::process::id().to_string();
        let mut cmd = Command::new(exe);
        cmd.arg("--managed-by-pixelperch")
            .arg("--parent-pid")
            .arg(&parent_pid);
        if let Some(dir) = exe.parent() {
            cmd.current_dir(dir);
        }
        cmd.stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped())
            .env("PIXELPERCH_SETTINGS_PIPE", "1");
        match cmd.spawn() {
            Ok(mut child) => {
                if let (Some(reader), Some(writer)) = (child.stdout.take(), child.stdin.take()) {
                    let tx = self.tx.clone();
                    net::spawn("settings-bridge", move || crate::settings::bridge::serve(reader, writer, tx));
                }
                if let Some(job) = self.job {
                    let proc_handle = HANDLE(child.as_raw_handle() as *mut _);
                    unsafe {
                        let _ = AssignProcessToJobObject(job, proc_handle);
                    }
                }
                self.child = Some(child);
                if let Some(line) = self.theme.clone() {
                    net::spawn("spark-ipc-theme", move || { let _ = send_sync(&line, 50); });
                }
            }
            Err(e) => log::debug(&format!("companion spark-ui spawn failed: {e}")),
        }
    }

    /// Checks whether the companion is still alive; restarts it with backoff if it died.
    pub fn ensure_running(&mut self) -> bool {
        if self.exe.is_none() {
            return false;
        }
        if let Some(child) = &mut self.child {
            match child.try_wait() {
                Ok(None) => return true,
                Ok(Some(status)) => {
                    log::debug(&format!("companion spark-ui exited with {status}"));
                    self.child = None;
                }
                Err(e) => {
                    log::debug(&format!("companion try_wait failed: {e}"));
                    self.child = None;
                }
            }
        }
        if self.window_start.elapsed() > RESTART_WINDOW {
            self.window_start = Instant::now();
            self.restarts = 0;
        }
        if self.restarts >= MAX_RESTARTS_PER_WINDOW {
            log::debug("companion spark-ui restart cap reached; waiting");
            return false;
        }
        self.restarts += 1;
        self.spawn_now();
        self.child.is_some()
    }

    /// Sends a command asynchronously so the UI thread never stalls.
    pub fn send(&mut self, cmd: CompanionCmd) {
        let restarted = self.child.is_none();
        if !self.ensure_running() {
            return;
        }
        let line = cmd.to_json_line();
        let attempts = if matches!(cmd, CompanionCmd::OpenSettings | CompanionCmd::OpenSyncSettings) { 80 } else if restarted { 15 } else { 4 };
        net::spawn("spark-ipc-send", move || {
            let _ = send_sync(line, attempts);
        });
    }

    /// Send the configured palette, not temporary music or fullscreen overrides.
    pub fn sync_theme(&mut self, theme: &crate::config::Theme) {
        if self.exe.is_none() {
            return;
        }
        let line = theme_message(theme);
        if self.theme.as_ref() == Some(&line) {
            return;
        }
        self.theme = Some(line.clone());
        net::spawn("spark-ipc-theme", move || { let _ = send_sync(&line, 50); });
    }

    /// Asks `spark-ui.exe` to flush SQLite and exit cleanly before dropping the Job Object.
    pub fn shutdown(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = send_sync(CompanionCmd::Quit.to_json_line(), 2);
            let deadline = Instant::now() + Duration::from_millis(GRACEFUL_QUIT_MS);
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(30));
                    }
                    _ => {
                        let _ = child.kill();
                        let _ = child.wait();
                        break;
                    }
                }
            }
        }
        if let Some(job) = self.job.take() {
            unsafe {
                let _ = CloseHandle(job);
            }
        }
    }
}

fn theme_message(theme: &crate::config::Theme) -> String {
    let crate::config::Rgba(r, g, b, _) = theme.tint;
    let crate::config::Rgba(ar, ag, ab, _) = theme.accent;
    let mode = if crate::window::tray::wants_dark_menu(theme) { "dark" } else { "light" };
    let mut message = serde_json::json!({
        "cmd": "set_theme", "mode": mode, "tint": [r, g, b], "accent": [ar, ag, ab],
        "solid": theme.backdrop == crate::config::Backdrop::Solid,
    }).to_string();
    message.push('\n');
    message
}

impl Drop for Companion {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_lines_match_spark_ui_ipc_protocol() {
        assert_eq!(CompanionCmd::OpenLauncher.to_json_line(), "{\"cmd\":\"open_launcher\"}\n");
        assert_eq!(CompanionCmd::OpenClipboard.to_json_line(), "{\"cmd\":\"open_clipboard\"}\n");
        assert_eq!(CompanionCmd::OpenNotes.to_json_line(), "{\"cmd\":\"open_notes\"}\n");
        assert_eq!(CompanionCmd::OpenDictionary.to_json_line(), "{\"cmd\":\"open_dictionary\"}\n");
        assert_eq!(CompanionCmd::StartCapture.to_json_line(), "{\"cmd\":\"start_capture\"}\n");
        assert_eq!(CompanionCmd::OpenSyncSettings.to_json_line(), "{\"cmd\":\"open_sync_settings\"}\n");
        assert_eq!(CompanionCmd::Quit.to_json_line(), "{\"cmd\":\"quit\"}\n");
    }

    #[test]
    fn palette_uses_one_line_and_preserves_rgb() {
        let line = theme_message(&crate::config::Theme::default());
        assert_eq!(line.lines().count(), 1);
        assert!(line.ends_with('\n'));
        let msg: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(msg["mode"], "dark");
        assert_eq!(msg["accent"], serde_json::json!([43, 228, 234]));
        assert_eq!(msg["solid"], false);
    }

    #[test]
    fn pipe_name_targets_local_session_namespace() {
        let name = pipe_name();
        assert!(name.starts_with(r"\\.\pipe\PixelPerch.SparkUI."));
    }
}
