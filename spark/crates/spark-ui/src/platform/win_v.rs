use std::{
    io,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA, ERROR_SUCCESS, FILETIME, HWND,
            LPARAM,
        },
        System::{
            Registry::{
                HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_DWORD, REG_SZ, REG_VALUE_TYPE,
                RRF_RT_REG_DWORD, RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
                RegGetValueW, RegOpenKeyExW, RegSetValueExW,
            },
            RestartManager::{
                CCH_RM_SESSION_KEY, RM_UNIQUE_PROCESS, RmCancelCurrentTask, RmEndSession,
                RmRegisterResources, RmRestart, RmShutdown, RmStartSession,
            },
            Threading::{GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
        UI::WindowsAndMessaging::{
            EnumWindows, FindWindowW, GetShellWindow, GetWindowThreadProcessId,
        },
    },
    core::{PCWSTR, w},
};

pub struct Registry {
    pub advanced: PCWSTR,
    pub clipboard: PCWSTR,
}

impl Default for Registry {
    fn default() -> Self {
        Self {
            advanced: w!("Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\Advanced"),
            clipboard: w!("Software\\Microsoft\\Clipboard"),
        }
    }
}

impl Registry {
    pub fn hotkeys(&self) -> io::Result<Option<String>> {
        let Some(bytes) = read(self.advanced, w!("DisabledHotkeys"), RRF_RT_REG_SZ)? else {
            return Ok(None);
        };
        let (pairs, trailing) = bytes.as_chunks::<2>();
        let wide: Vec<_> = pairs.iter().copied().map(u16::from_le_bytes).collect();
        if !trailing.is_empty() || wide.last() != Some(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Invalid DisabledHotkeys registry string",
            ));
        }
        String::from_utf16(&wide[..wide.len() - 1])
            .map(Some)
            .map_err(io::Error::other)
    }

    pub fn set_hotkeys(&self, value: Option<&str>) -> io::Result<()> {
        let value: Option<Vec<_>> = value.map(|value| {
            value
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect()
        });
        write(
            self.advanced,
            w!("DisabledHotkeys"),
            REG_SZ,
            value.as_deref(),
        )
    }

    pub fn history(&self) -> io::Result<Option<u32>> {
        read(
            self.clipboard,
            w!("EnableClipboardHistory"),
            RRF_RT_REG_DWORD,
        )?
        .map(|bytes| {
            bytes.try_into().map(u32::from_le_bytes).map_err(|_| {
                io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Invalid EnableClipboardHistory DWORD",
                )
            })
        })
        .transpose()
    }

    pub fn set_history(&self, value: Option<u32>) -> io::Result<()> {
        let bytes = value.map(u32::to_le_bytes);
        write(
            self.clipboard,
            w!("EnableClipboardHistory"),
            REG_DWORD,
            bytes.as_ref().map(|value| value.as_slice()),
        )
    }
}

fn read(path: PCWSTR, name: PCWSTR, kind: u32) -> io::Result<Option<Vec<u8>>> {
    let mut length = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            path,
            name,
            kind,
            null_mut(),
            null_mut(),
            &mut length,
        )
    };
    if status == ERROR_FILE_NOT_FOUND {
        return Ok(None);
    }
    check(status)?;
    loop {
        let mut bytes = vec![0_u8; length as usize];
        let status = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                path,
                name,
                kind,
                null_mut(),
                bytes.as_mut_ptr().cast(),
                &mut length,
            )
        };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(None);
        }
        if status == ERROR_MORE_DATA {
            continue;
        }
        check(status)?;
        bytes.truncate(length as usize);
        return Ok(Some(bytes));
    }
}

fn write(path: PCWSTR, name: PCWSTR, kind: REG_VALUE_TYPE, bytes: Option<&[u8]>) -> io::Result<()> {
    let mut handle: HKEY = null_mut();
    if let Some(bytes) = bytes {
        check(unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path,
                0,
                null(),
                0,
                KEY_SET_VALUE,
                null(),
                &mut handle,
                null_mut(),
            )
        })?;
        let status =
            unsafe { RegSetValueExW(handle, name, 0, kind, bytes.as_ptr(), bytes.len() as u32) };
        unsafe { RegCloseKey(handle) };
        check(status)
    } else {
        let status =
            unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, path, 0, KEY_SET_VALUE, &mut handle) };
        if status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        check(status)?;
        let status = unsafe { RegDeleteValueW(handle, name) };
        unsafe { RegCloseKey(handle) };
        if status == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            check(status)
        }
    }
}

fn window_pid(window: HWND) -> Option<u32> {
    let mut pid = 0;
    if !window.is_null() {
        unsafe { GetWindowThreadProcessId(window, &mut pid) };
    }
    (pid != 0).then_some(pid)
}

fn taskbar_pid() -> Option<u32> {
    window_pid(unsafe { FindWindowW(w!("Shell_TrayWnd"), null()) })
}

pub fn shell_pid() -> Option<u32> {
    // Explorer may recreate its taskbar without terminating the desktop shell.
    taskbar_pid().or_else(|| {
        let shell = unsafe { GetShellWindow() };
        if shell.is_null() {
            return None;
        }
        // GetShellWindow may return the interactive shell even on a private desktop.
        let mut local_shell = shell;
        unsafe extern "system" fn find_shell(window: HWND, state: LPARAM) -> i32 {
            let shell = unsafe { &mut *(state as *mut HWND) };
            if window == *shell {
                *shell = null_mut();
                0
            } else {
                1
            }
        }
        unsafe { EnumWindows(Some(find_shell), (&mut local_shell as *mut HWND) as LPARAM) };
        if local_shell.is_null() {
            window_pid(shell)
        } else {
            None
        }
    })
}

pub fn restart_explorer() -> io::Result<()> {
    let Some(before) = shell_pid() else {
        return start_explorer();
    };
    let shell = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, before) };
    if shell.is_null() {
        return Err(io::Error::last_os_error());
    }
    let [mut creation, mut exit, mut kernel, mut user] = [FILETIME::default(); 4];
    let got_times =
        unsafe { GetProcessTimes(shell, &mut creation, &mut exit, &mut kernel, &mut user) };
    let error = io::Error::last_os_error();
    unsafe { CloseHandle(shell) };
    if got_times == 0 {
        return Err(error);
    }
    let mut session = 0;
    let mut key = [0_u16; CCH_RM_SESSION_KEY as usize + 1];
    check(unsafe { RmStartSession(&mut session, 0, key.as_mut_ptr()) })?;
    let target = RM_UNIQUE_PROCESS {
        dwProcessId: before,
        ProcessStartTime: creation,
    };
    let result = (|| {
        check(unsafe { RmRegisterResources(session, 0, null(), 1, &target, 0, null()) })?;
        let (finished, watcher) = std::sync::mpsc::channel::<()>();
        let timer = std::thread::spawn(move || {
            // Preserve Pane's 30-second Restart Manager cancellation window.
            if watcher
                .recv_timeout(std::time::Duration::from_secs(30))
                .is_err()
            {
                unsafe { RmCancelCurrentTask(session) };
            }
        });
        // Flags=0 requests a normal shutdown and leaves a refusing Explorer alive.
        let shutdown = unsafe { RmShutdown(session, 0, None) };
        let _ = finished.send(());
        timer
            .join()
            .map_err(|_| io::Error::other("Explorer restart cancellation worker stopped"))?;
        let restart = unsafe { RmRestart(session, 0, None) };
        check(shutdown)?;
        check(restart)
    })();
    unsafe { RmEndSession(session) };
    // Match the existing shell restart readiness wait before reporting success.
    for _ in 0..40 {
        if taskbar_pid().is_some_and(|pid| pid != before) {
            return result;
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    }
    if shell_pid().is_none() {
        start_explorer()?;
        for _ in 0..40 {
            if taskbar_pid().is_some_and(|pid| pid != before) {
                return result;
            }
            std::thread::sleep(std::time::Duration::from_millis(250));
        }
    }
    result?;
    Err(io::Error::other("Explorer did not restart"))
}

fn start_explorer() -> io::Result<()> {
    let root =
        std::env::var_os("SystemRoot").ok_or_else(|| io::Error::other("SystemRoot is not set"))?;
    std::process::Command::new(std::path::PathBuf::from(root).join("explorer.exe")).spawn()?;
    Ok(())
}

fn check(status: u32) -> io::Result<()> {
    if status == ERROR_SUCCESS {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(status as i32))
    }
}
