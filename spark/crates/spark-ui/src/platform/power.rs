use gpui_kit::Window;
use std::{
    io,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    ptr::null_mut,
    sync::Mutex,
};
use windows_sys::Win32::Foundation::{GetLastError, HWND, LPARAM, LRESULT, LUID, WPARAM};
use windows_sys::Win32::Security::{
    AdjustTokenPrivileges, LUID_AND_ATTRIBUTES, LookupPrivilegeValueW, SE_PRIVILEGE_ENABLED,
    SE_SHUTDOWN_NAME, TOKEN_ADJUST_PRIVILEGES, TOKEN_PRIVILEGES, TOKEN_QUERY,
};
use windows_sys::Win32::System::Power::{IsPwrHibernateAllowed, SetSuspendState};
use windows_sys::Win32::System::Shutdown::{
    EWX_LOGOFF, ExitWindowsEx, SHTDN_REASON_FLAG_PLANNED, SHTDN_REASON_MAJOR_APPLICATION,
};
use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    PBT_APMRESUMEAUTOMATIC, WM_NCDESTROY, WM_POWERBROADCAST, WM_TIMECHANGE,
};

pub fn listen(window: &Window) -> io::Result<async_channel::Receiver<()>> {
    unsafe extern "system" fn changed(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        data: usize,
    ) -> LRESULT {
        let sender = data as *mut async_channel::Sender<()>;
        unsafe {
            if message == WM_TIMECHANGE
                || (message == WM_POWERBROADCAST && wparam == PBT_APMRESUMEAUTOMATIC as usize)
            {
                let _ = (*sender).try_send(());
            }
            if message == WM_NCDESTROY {
                RemoveWindowSubclass(hwnd, Some(changed), id);
                drop(Box::from_raw(sender));
            }
            DefSubclassProc(hwnd, message, wparam, lparam)
        }
    }
    let (sender, receiver) = async_channel::unbounded();
    let sender = Box::into_raw(Box::new(sender));
    unsafe {
        if SetWindowSubclass(super::hwnd(window), Some(changed), 1, sender as usize) == 0 {
            drop(Box::from_raw(sender));
            return Err(io::Error::other("Could not listen for system time changes"));
        }
    }
    Ok(receiver)
}

pub fn sign_out() -> io::Result<()> {
    if end_session(EWX_LOGOFF) {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub fn hibernate_available() -> bool {
    unsafe { IsPwrHibernateAllowed() }
}

pub fn hibernate() -> io::Result<()> {
    with_shutdown_privilege(|| unsafe { SetSuspendState(true, false, false) })
}

fn end_session(flags: u32) -> bool {
    let reason = SHTDN_REASON_MAJOR_APPLICATION | SHTDN_REASON_FLAG_PLANNED;
    unsafe { ExitWindowsEx(flags, reason) != 0 }
}

fn with_shutdown_privilege(action: impl FnOnce() -> bool) -> io::Result<()> {
    // AdjustTokenPrivileges changes the process token shared by timer and launcher actions.
    static POWER_PRIVILEGE: Mutex<()> = Mutex::new(());
    let _exclusive = POWER_PRIVILEGE
        .lock()
        .map_err(|_| io::Error::other("The power privilege operation was interrupted"))?;
    unsafe {
        let mut luid = LUID::default();
        if LookupPrivilegeValueW(std::ptr::null(), SE_SHUTDOWN_NAME, &mut luid) == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut token = null_mut();
        if OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
            &mut token,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let token = OwnedHandle::from_raw_handle(token);
        let privileges = TOKEN_PRIVILEGES {
            PrivilegeCount: 1,
            Privileges: [LUID_AND_ATTRIBUTES {
                Luid: luid,
                Attributes: SE_PRIVILEGE_ENABLED,
            }],
        };
        let mut previous = TOKEN_PRIVILEGES::default();
        let mut length = size_of::<TOKEN_PRIVILEGES>() as u32;
        let enabled = AdjustTokenPrivileges(
            token.as_raw_handle(),
            0,
            &privileges,
            length,
            &mut previous,
            &mut length,
        );
        if enabled == 0 || GetLastError() != 0 {
            return Err(io::Error::last_os_error());
        }
        let result = if action() {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        };
        if previous.PrivilegeCount != 0 {
            let restored = AdjustTokenPrivileges(
                token.as_raw_handle(),
                0,
                &previous,
                0,
                null_mut(),
                null_mut(),
            );
            if (restored == 0 || GetLastError() != 0) && result.is_ok() {
                return Err(io::Error::last_os_error());
            }
        }
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::{
        Foundation::{ERROR_ACCESS_DENIED, SetLastError},
        Security::{PRIVILEGE_SET, PrivilegeCheck},
    };

    #[test]
    #[ignore = "requires a Windows account with SeShutdownPrivilege"]
    fn shutdown_permission_is_restored_on_success_and_failure() {
        let mut handle = null_mut();
        let mut luid = LUID::default();
        unsafe {
            assert_ne!(
                OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut handle),
                0
            );
            assert_ne!(
                LookupPrivilegeValueW(std::ptr::null(), SE_SHUTDOWN_NAME, &mut luid),
                0
            );
        }
        let token = unsafe { OwnedHandle::from_raw_handle(handle) };
        let is_enabled = || {
            let mut privileges = PRIVILEGE_SET {
                PrivilegeCount: 1,
                Control: 0,
                Privilege: [LUID_AND_ATTRIBUTES {
                    Luid: luid,
                    Attributes: 0,
                }],
            };
            let mut matched = 0;
            assert_ne!(
                unsafe { PrivilegeCheck(token.as_raw_handle(), &mut privileges, &mut matched) },
                0
            );
            matched != 0
        };
        let original = is_enabled();
        let mut enabled_during_action = false;
        with_shutdown_privilege(|| {
            enabled_during_action = is_enabled();
            true
        })
        .unwrap();
        assert!(enabled_during_action);
        assert_eq!(is_enabled(), original);

        let error = with_shutdown_privilege(|| {
            enabled_during_action = is_enabled();
            unsafe { SetLastError(ERROR_ACCESS_DENIED) };
            false
        })
        .unwrap_err();
        assert!(enabled_during_action);
        assert_eq!(error.raw_os_error(), Some(ERROR_ACCESS_DENIED as i32));
        assert_eq!(is_enabled(), original);
    }
}
