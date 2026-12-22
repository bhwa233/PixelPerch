use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::Win32::{
    Foundation::{HWND, RECT},
    UI::{
        Input::KeyboardAndMouse::{
            INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS, KEYBDINPUT,
            KEYEVENTF_KEYUP, MOUSEEVENTF_WHEEL, MOUSEINPUT, SendInput, SetActiveWindow, SetFocus,
            VK_MENU,
        },
        Shell::ShellExecuteW,
        WindowsAndMessaging::{
            GWL_EXSTYLE, GWL_STYLE, GetWindowLongW, GetWindowRect, HWND_TOPMOST, IsIconic,
            SW_RESTORE, SW_SHOW, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SWP_SHOWWINDOW, SetCursorPos, SetForegroundWindow, SetWindowDisplayAffinity,
            SetWindowLongW, SetWindowPos, ShowWindow, WDA_EXCLUDEFROMCAPTURE, WS_BORDER,
            WS_CAPTION, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP, WS_THICKFRAME,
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

/// Applies borderless topmost virtual-desktop geometry and capture exclusion without
/// showing or activating the window yet, so the caller can render the first frame first.
pub fn prepare_fullscreen_overlay(hwnd: HWND, x: i32, y: i32, width: i32, height: i32) {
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
        let flags = SWP_FRAMECHANGED | SWP_NOACTIVATE;
        let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, width, height, flags);

        // Moving across mixed-DPI monitors can trigger WM_DPICHANGED inside SetWindowPos,
        // causing GPUI's handler to resize the window to Windows' suggested rect. Re-apply
        // the exact virtual-desktop bounds once if that happened.
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_ok()
            && (rect.left != x
                || rect.top != y
                || rect.right - rect.left != width
                || rect.bottom - rect.top != height)
        {
            let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), x, y, width, height, flags);
        }
    }
}

/// Shows the overlay topmost and reliably brings it to the foreground without invoking
/// GPUI's `Window::activate_window()` (which would apply a deferred `initial_placement`
/// for windows created with `show: false` and shrink the first resident capture).
pub fn show_and_activate_overlay(hwnd: HWND) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetActiveWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        if !SetForegroundWindow(hwnd).as_bool() {
            // Resident background processes can be blocked by Windows' foreground lock.
            // Mirror GPUI's VK_MENU input workaround so Esc / keyboard shortcuts work immediately.
            let inputs = [
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VK_MENU,
                            dwFlags: KEYBD_EVENT_FLAGS(0),
                            ..Default::default()
                        },
                    },
                },
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VK_MENU,
                            dwFlags: KEYEVENTF_KEYUP,
                            ..Default::default()
                        },
                    },
                },
            ];
            let _ = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
            let _ = SetForegroundWindow(hwnd);
            let _ = SetActiveWindow(hwnd);
            let _ = SetFocus(Some(hwnd));
        }
    }
}

/// Configures the given GPUI window as a borderless topmost virtual-desktop overlay,
/// excludes it from Windows screen capture (`WDA_EXCLUDEFROMCAPTURE`), and activates it.
pub fn configure_fullscreen_overlay(hwnd: HWND, x: i32, y: i32, width: i32, height: i32) {
    prepare_fullscreen_overlay(hwnd, x, y, width, height);
    show_and_activate_overlay(hwnd);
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
