use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::Win32::{
    Foundation::HWND,
    UI::{
        Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput,
        },
        Shell::ShellExecuteW,
        WindowsAndMessaging::{
            GWL_EXSTYLE, GWL_STYLE, GetWindowLongW, HWND_TOPMOST, SW_SHOW, SWP_FRAMECHANGED,
            SWP_NOACTIVATE, SWP_SHOWWINDOW, SetCursorPos, SetForegroundWindow,
            SetWindowDisplayAffinity, SetWindowLongW, SetWindowPos, WDA_EXCLUDEFROMCAPTURE,
            WS_BORDER, WS_CAPTION, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_THICKFRAME,
        },
    },
};
use windows::core::{PCWSTR, w};

pub fn hwnd_from_window(window: &impl HasWindowHandle) -> Option<HWND> {
    let handle = window.window_handle().ok()?;
    match handle.as_raw() {
        RawWindowHandle::Win32(win32) => Some(HWND(win32.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Configures the given GPUI window as a borderless topmost virtual-desktop overlay
/// and excludes it from Windows screen capture (`WDA_EXCLUDEFROMCAPTURE`).
pub fn configure_fullscreen_overlay(hwnd: HWND, x: i32, y: i32, width: i32, height: i32) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let clean_style = (style & !(WS_CAPTION.0 | WS_THICKFRAME.0 | WS_BORDER.0)) | WS_POPUP.0;
        SetWindowLongW(hwnd, GWL_STYLE, clean_style as i32);

        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        SetWindowLongW(
            hwnd,
            GWL_EXSTYLE,
            (ex_style | WS_EX_TOPMOST.0 | WS_EX_TOOLWINDOW.0) as i32,
        );

        let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Repositions the overlay window to a compact floating bar (e.g. during scroll capture)
/// without stealing focus from the target scrollable window.
pub fn move_topmost_window(hwnd: HWND, x: i32, y: i32, width: i32, height: i32, no_activate: bool) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let mut flags = SWP_FRAMECHANGED | SWP_SHOWWINDOW;
        if no_activate {
            flags |= SWP_NOACTIVATE;
        }
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, width, height, flags);
    }
}

/// Restores normal decorated window chrome (used after scroll capture finishes into editor mode).
pub fn configure_editor_window(hwnd: HWND, x: i32, y: i32, width: i32, height: i32) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        let style = GetWindowLongW(hwnd, GWL_STYLE) as u32;
        let normal = (style & !WS_POPUP.0) | WS_CAPTION.0 | WS_THICKFRAME.0 | WS_BORDER.0;
        SetWindowLongW(hwnd, GWL_STYLE, normal as i32);
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            x,
            y,
            width,
            height,
            SWP_FRAMECHANGED | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(hwnd);
    }
}

/// Moves the system cursor to `(vx, vy)` and sends a vertical mouse wheel notch downward (`delta < 0`).
pub fn send_wheel_scroll(vx: i32, vy: i32, delta: i32) {
    unsafe {
        let _ = SetCursorPos(vx, vy);
        let input = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 0,
                    dy: 0,
                    mouseData: delta as u32,
                    dwFlags: MOUSEEVENTF_WHEEL,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        };
        let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
    }
}

pub fn open_url(url: &str) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return;
    }
    let wide: Vec<u16> = OsStr::new(trimmed)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOW,
        );
    }
}
