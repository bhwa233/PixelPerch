use gpui_kit::{App, AppContext, Bounds, Pixels, Task, Window};
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
use std::io;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};
use std::time::Duration;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::Com::CoTaskMemFree;
use windows_sys::Win32::System::DataExchange::GetClipboardOwner;
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, MOD_NOREPEAT,
    MOD_WIN, RegisterHotKey, SendInput, UnregisterHotKey, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN,
    VK_SHIFT, VK_V,
};
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, FOLDERID_CommonPrograms, FOLDERID_Programs, RemoveWindowSubclass,
    SHGetKnownFolderPath, SetWindowSubclass, ShellExecuteW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub mod clipboard;
pub mod credentials;
pub mod desktop_trigger;
pub mod host;
pub mod hotkey_recorder;
pub mod http;
pub mod launcher_position;
pub mod panel_keys;
pub mod power;
pub mod selection;
pub mod tray;
pub mod win_v;

/// Register on a Win32 message thread and forward presses to the GPUI executor.
pub struct Hotkey {
    thread_id: u32,
    worker: Option<JoinHandle<()>>,
}

impl Hotkey {
    pub fn register_spec(
        spec: crate::settings::HotkeySpec,
    ) -> io::Result<(Self, async_channel::Receiver<()>)> {
        Self::with_modifiers(spec.vk, spec.modifiers, 1)
    }

    pub fn win_v() -> io::Result<(Self, async_channel::Receiver<()>)> {
        Self::with_modifiers(u32::from(VK_V), MOD_WIN, 1)
    }

    fn with_modifiers(
        key: u32,
        modifiers: u32,
        id: i32,
    ) -> io::Result<(Self, async_channel::Receiver<()>)> {
        let (ready, registration) = mpsc::sync_channel(0);
        let (sender, receiver) = async_channel::unbounded();
        let worker = thread::Builder::new()
            .name("pane-hotkey".into())
            .spawn(move || unsafe {
                let mut message = MSG::default();
                // Create the message queue before publishing the thread ID used for shutdown.
                PeekMessageW(&mut message, null_mut(), 0, 0, PM_NOREMOVE);
                if RegisterHotKey(null_mut(), id, modifiers | MOD_NOREPEAT, key) == 0 {
                    let _ = ready.send(Err(io::Error::last_os_error()));
                    return;
                }
                if ready.send(Ok(GetCurrentThreadId())).is_ok() {
                    while GetMessageW(&mut message, null_mut(), 0, 0) > 0 {
                        if message.message == WM_HOTKEY
                            && message.wParam == id as usize
                            && sender.send_blocking(()).is_err()
                        {
                            break;
                        }
                    }
                }
                UnregisterHotKey(null_mut(), id);
            })?;
        let thread_id = registration.recv().map_err(io::Error::other)??;
        Ok((
            Self {
                thread_id,
                worker: Some(worker),
            },
            receiver,
        ))
    }
}

impl Drop for Hotkey {
    fn drop(&mut self) {
        unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) };
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub fn programs_folders() -> io::Result<Vec<PathBuf>> {
    [FOLDERID_Programs, FOLDERID_CommonPrograms]
        .iter()
        .map(known_folder)
        .collect()
}

fn known_folder(id: &windows_sys::core::GUID) -> io::Result<PathBuf> {
    unsafe {
        let mut path = null_mut();
        let result = SHGetKnownFolderPath(id, 0, null_mut(), &mut path);
        if result < 0 {
            return Err(io::Error::other(format!(
                "Windows known folder error 0x{:08X}",
                result as u32
            )));
        }
        let length = (0..).take_while(|&i| *path.add(i) != 0).count();
        let wide = std::slice::from_raw_parts(path, length);
        let directory = PathBuf::from(std::ffi::OsString::from_wide(wide));
        CoTaskMemFree(path.cast());
        Ok(directory)
    }
}

pub(crate) fn hwnd(window: &Window) -> HWND {
    let handle = HasWindowHandle::window_handle(window).expect("GPUI window handle");
    match handle.as_raw() {
        RawWindowHandle::Win32(handle) => handle.hwnd.get() as HWND,
        _ => unreachable!("Pane requires a Win32 window"),
    }
}

pub fn foreground() -> HWND {
    unsafe { GetForegroundWindow() }
}

pub fn fullscreen_display(window: HWND) -> Option<gpui_kit::DisplayId> {
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    let mut bounds = windows_sys::Win32::Foundation::RECT::default();
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let display = unsafe {
        if window.is_null() || window == GetDesktopWindow() || window == GetShellWindow() {
            return None;
        }
        let style = GetWindowLongPtrW(window, GWL_STYLE) as u32;
        // A maximized decorated window can cover a monitor when the taskbar auto-hides.
        if IsZoomed(window) != 0 && (style & WS_CAPTION == WS_CAPTION || style & WS_THICKFRAME != 0)
        {
            return None;
        }
        let mut class = [0; 256];
        let length = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32);
        if length > 0
            && matches!(
                String::from_utf16_lossy(&class[..length as usize]).as_str(),
                "Progman" | "WorkerW"
            )
        {
            return None;
        }
        let display = MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST);
        if GetWindowRect(window, &mut bounds) == 0 || GetMonitorInfoW(display, &mut monitor) == 0 {
            return None;
        }
        display
    };
    let screen = monitor.rcMonitor;
    (bounds.left <= screen.left
        && bounds.top <= screen.top
        && bounds.right >= screen.right
        && bounds.bottom >= screen.bottom)
        .then(|| gpui_kit::DisplayId::new(display as u64))
}

pub fn work_area(window: usize) -> Option<windows_sys::Win32::Foundation::RECT> {
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromWindow,
    };
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let result = unsafe {
        GetMonitorInfoW(
            MonitorFromWindow(window as HWND, MONITOR_DEFAULTTONEAREST),
            &mut monitor,
        )
    };
    (result != 0).then_some(monitor.rcWork)
}

pub fn place_near_mouse(window: &Window, x: i32, y: i32) -> io::Result<()> {
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let point = windows_sys::Win32::Foundation::POINT { x, y };
    let nearest = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    if unsafe { GetMonitorInfoW(nearest, &mut monitor) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let bounds = pin_bounds(window)?;
    let area = monitor.rcWork;
    let x = x.min(area.right - bounds.width).max(area.left);
    let y = y.min(area.bottom - bounds.height).max(area.top);
    if unsafe {
        SetWindowPos(
            hwnd(window),
            HWND_TOPMOST,
            x,
            y,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOSIZE,
        )
    } == 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn place_popup_near_mouse(
    window: &Window,
    x: i32,
    y: i32,
    width: f32,
    height: f32,
) -> io::Result<()> {
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint,
    };
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let point = windows_sys::Win32::Foundation::POINT { x, y };
    let nearest = unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) };
    if unsafe { GetMonitorInfoW(nearest, &mut monitor) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let scale = window.scale_factor();
    let w = (width * scale).round() as i32;
    let h = (height * scale).round() as i32;
    let area = monitor.rcWork;
    let px_x = (x - w / 2).clamp(area.left + 8, (area.right - w - 8).max(area.left));
    let px_y = if y - h - 8 >= area.top {
        y - h - 8
    } else {
        (y + 8).min((area.bottom - h - 8).max(area.top))
    };
    fit_workspace_client(
        window,
        windows_sys::Win32::Foundation::RECT {
            left: px_x,
            top: px_y,
            right: px_x + w,
            bottom: px_y + h,
        },
    )?;
    Ok(())
}

pub fn place_near_cursor(window: &Window) -> io::Result<()> {
    let mut cursor = windows_sys::Win32::Foundation::POINT::default();
    if unsafe { GetCursorPos(&mut cursor) } == 0 {
        return Err(io::Error::last_os_error());
    }
    place_near_mouse(window, cursor.x, cursor.y)
}

pub fn visible(window: &Window) -> bool {
    unsafe { IsWindowVisible(hwnd(window)) != 0 }
}

pub fn has_foreground(window: &Window) -> bool {
    foreground() == hwnd(window)
}

pub fn show(window: &mut Window, activate: bool) {
    let handle = hwnd(window);
    let command = unsafe {
        if IsIconic(handle) != 0 {
            if activate {
                SW_RESTORE
            } else {
                SW_SHOWNOACTIVATE
            }
        } else if activate {
            SW_SHOW
        } else {
            SW_SHOWNOACTIVATE
        }
    };
    unsafe { ShowWindow(handle, command) };
    if activate {
        window.activate_window();
        if !has_foreground(window) {
            engage_popup(window);
        }
    }
    window.refresh();
}

pub fn place_passive(
    window: &Window,
    bounds: Bounds<Pixels>,
    display: Option<gpui_kit::DisplayId>,
) -> io::Result<()> {
    use windows_sys::Win32::Foundation::POINT;
    use windows_sys::Win32::Graphics::Gdi::{HMONITOR, MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

    // GPUI's hidden HWND starts at CW_USEDEFAULT. Use the configured display's
    // scale for its initial bounds, with the same primary display default as GPUI.
    let monitor = display.map_or_else(
        || unsafe { MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY) },
        |display| u64::from(display) as HMONITOR,
    );
    let (mut horizontal, mut vertical) = (0, 0);
    let result =
        unsafe { GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut horizontal, &mut vertical) };
    if result < 0 {
        return Err(io::Error::other(format!(
            "Could not read display DPI (0x{:08X})",
            result as u32
        )));
    }
    let bounds = bounds.to_device_pixels(horizontal as f32 / USER_DEFAULT_SCREEN_DPI as f32);
    let placed = unsafe {
        SetWindowPos(
            hwnd(window),
            null_mut(),
            bounds.origin.x.0,
            bounds.origin.y.0,
            bounds.size.width.0,
            bounds.size.height.0,
            SWP_NOACTIVATE | SWP_NOZORDER,
        )
    };
    if placed == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn set_pin_bounds(
    window: &Window,
    bounds: crate::screenshots::PinBounds,
    topmost: bool,
) -> io::Result<()> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{HWND_NOTOPMOST, HWND_TOPMOST};
    let placed = unsafe {
        SetWindowPos(
            hwnd(window),
            if topmost {
                HWND_TOPMOST
            } else {
                HWND_NOTOPMOST
            },
            bounds.x,
            bounds.y,
            bounds.width,
            bounds.height,
            SWP_NOACTIVATE,
        )
    };
    if placed == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub fn fit_workspace_client(
    window: &Window,
    area: windows_sys::Win32::Foundation::RECT,
) -> io::Result<bool> {
    fit_client_bounds(window, area, true)
}

pub fn fit_client_bounds(
    window: &Window,
    area: windows_sys::Win32::Foundation::RECT,
    topmost: bool,
) -> io::Result<bool> {
    use windows_sys::Win32::{
        Foundation::{POINT, RECT},
        Graphics::Gdi::ClientToScreen,
    };
    let handle = hwnd(window);
    let mut client = RECT::default();
    let mut origin = POINT::default();
    if unsafe {
        GetClientRect(handle, &mut client) == 0 || ClientToScreen(handle, &mut origin) == 0
    } {
        return Err(io::Error::last_os_error());
    }
    let dx = area.left - origin.x;
    let dy = area.top - origin.y;
    let dw = area.right - area.left - client.right;
    let dh = area.bottom - area.top - client.bottom;
    if dx == 0 && dy == 0 && dw == 0 && dh == 0 {
        return Ok(false);
    }
    // The work area describes the drawable region. Preserve the actual Win32 frame.
    let mut outer = pin_bounds(window)?;
    outer.x += dx;
    outer.y += dy;
    outer.width += dw;
    outer.height += dh;
    set_pin_bounds(window, outer, topmost)?;
    Ok(true)
}

pub fn recover_pin_bounds(
    bounds: crate::screenshots::PinBounds,
) -> io::Result<crate::screenshots::PinBounds> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::{
        GetMonitorInfoW, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromRect,
    };
    let rect = RECT {
        left: bounds.x,
        top: bounds.y,
        right: bounds.x.saturating_add(bounds.width),
        bottom: bounds.y.saturating_add(bounds.height),
    };
    let mut monitor = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        if GetMonitorInfoW(
            MonitorFromRect(&rect, MONITOR_DEFAULTTONEAREST),
            &mut monitor,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    let work = monitor.rcWork;
    if rect.left < work.right
        && rect.right > work.left
        && rect.top < work.bottom
        && rect.bottom > work.top
    {
        return Ok(bounds);
    }
    let width = bounds.width.min(work.right - work.left);
    let height = bounds.height.min(work.bottom - work.top);
    Ok(crate::screenshots::PinBounds {
        x: bounds.x.clamp(work.left, work.right - width),
        y: bounds.y.clamp(work.top, work.bottom - height),
        width,
        height,
    })
}

pub fn resize_window(window: &Window, width_dip: f32, height_dip: f32) -> io::Result<()> {
    let scale = window.scale_factor();
    let handle = hwnd(window);
    let mut outer = windows_sys::Win32::Foundation::RECT::default();
    let mut client = windows_sys::Win32::Foundation::RECT::default();
    if unsafe { GetWindowRect(handle, &mut outer) == 0 || GetClientRect(handle, &mut client) == 0 }
    {
        return Err(io::Error::last_os_error());
    }
    // SetWindowPos takes the outer size, while the launcher layout uses client pixels.
    let width = (width_dip * scale).round() as i32 + (outer.right - outer.left) - client.right;
    let height = (height_dip * scale).round() as i32 + (outer.bottom - outer.top) - client.bottom;
    let ok = unsafe {
        SetWindowPos(
            handle,
            null_mut(),
            0,
            0,
            width,
            height,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        )
    };
    if ok == 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    }
}

pub fn pin_bounds(window: &Window) -> io::Result<crate::screenshots::PinBounds> {
    use windows_sys::Win32::{Foundation::RECT, UI::WindowsAndMessaging::GetWindowRect};
    let mut bounds = RECT::default();
    if unsafe { GetWindowRect(hwnd(window), &mut bounds) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(crate::screenshots::PinBounds {
        x: bounds.left,
        y: bounds.top,
        width: bounds.right - bounds.left,
        height: bounds.bottom - bounds.top,
    })
}

pub fn restore_foreground(window: &Window, previous: HWND) {
    let panel = hwnd(window);
    unsafe {
        if GetForegroundWindow() == panel && previous != panel && IsWindow(previous) != 0 {
            SetForegroundWindow(previous);
        }
    }
}

// Cross-thread activation can complete after SetForegroundWindow returns. Use
// Pane's existing focus budget and polling interval for every paste panel.
pub(crate) const PASTE_FOCUS_BUDGET: Duration = Duration::from_millis(300);
pub(crate) const PASTE_FOCUS_POLL: Duration = Duration::from_millis(10);

pub struct PasteTarget {
    target: HWND,
    process: u32,
    sequence: u32,
}

pub fn modifiers_held() -> bool {
    [VK_CONTROL, VK_SHIFT, VK_MENU, VK_LWIN, VK_RWIN]
        .into_iter()
        .any(|key| unsafe { GetAsyncKeyState(key.into()) < 0 })
}

pub fn begin_paste(
    window: &Window,
    target: HWND,
    content: clipboard::Paste,
) -> io::Result<PasteTarget> {
    let mut process = 0;
    if target == hwnd(window) || unsafe { GetWindowThreadProcessId(target, &mut process) } == 0 {
        return Err(io::Error::other("The paste target is no longer available"));
    }
    if modifiers_held() {
        return Err(io::Error::other("Release the modifier keys before pasting"));
    }
    if foreground() != target && !has_foreground(window) {
        return Err(io::Error::other("The foreground window changed"));
    }
    clipboard::write(window, content)?;
    let sequence = clipboard::sequence();
    // Check ownership after reading the sequence so a concurrent writer's sequence
    // cannot be adopted as the sequence of the content just written.
    if unsafe { GetClipboardOwner() } != hwnd(window) {
        return Err(io::Error::other("The clipboard changed before pasting"));
    }
    let paste_target = PasteTarget {
        target,
        process,
        sequence,
    };
    if foreground() != target {
        if !has_foreground(window) {
            return Err(io::Error::other("The foreground window changed"));
        }
        paste_target.check_window()?;
        unsafe { SetForegroundWindow(target) };
    }
    Ok(paste_target)
}

impl PasteTarget {
    fn check_window(&self) -> io::Result<()> {
        let mut process = 0;
        if unsafe { GetWindowThreadProcessId(self.target, &mut process) } == 0 {
            return Err(io::Error::other("The paste target closed"));
        }
        if process != self.process {
            return Err(io::Error::other(
                "The paste target belongs to a different process",
            ));
        }
        Ok(())
    }

    pub fn ready(&self, window: &Window) -> io::Result<bool> {
        let current = foreground();
        if self.sequence != clipboard::sequence() {
            return Err(io::Error::other("The clipboard changed before pasting"));
        }
        self.check_window()?;
        if current == self.target {
            return Ok(true);
        }
        if current.is_null() || current == hwnd(window) {
            return Ok(false);
        }
        Err(io::Error::other("The foreground window changed"))
    }

    pub fn send(&self) -> io::Result<()> {
        self.check_window()?;
        if foreground() != self.target || self.sequence != clipboard::sequence() || modifiers_held()
        {
            return Err(io::Error::other(
                "The paste target, clipboard, or modifier state changed",
            ));
        }
        send_paste_chord()
    }
}

fn send_paste_chord() -> io::Result<()> {
    let key = |virtual_key, flags| INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: virtual_key,
                dwFlags: flags,
                ..Default::default()
            },
        },
    };
    let input = [
        key(VK_CONTROL, 0),
        key(VK_V, 0),
        key(VK_V, KEYEVENTF_KEYUP),
        key(VK_CONTROL, KEYEVENTF_KEYUP),
    ];
    let sent = unsafe { SendInput(4, input.as_ptr(), size_of::<INPUT>() as i32) };
    if sent != 4 {
        if sent == 1 {
            unsafe { SendInput(1, input[3..].as_ptr(), size_of::<INPUT>() as i32) };
        } else if sent > 1 {
            unsafe {
                SendInput(
                    4 - sent,
                    input[sent as usize..].as_ptr(),
                    size_of::<INPUT>() as i32,
                )
            };
        }
        return Err(io::Error::other("Windows rejected the paste shortcut"));
    }
    Ok(())
}

pub fn hide(window: &Window) {
    unsafe { ShowWindow(hwnd(window), SW_HIDE) };
}

pub fn keep_mouse_passive(window: &Window) -> io::Result<()> {
    unsafe extern "system" fn mouse_activation(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        _: usize,
    ) -> LRESULT {
        match message {
            WM_MOUSEACTIVATE
                if unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } & WS_EX_NOACTIVATE as isize
                    != 0 =>
            {
                MA_NOACTIVATE as LRESULT
            }
            WM_NCDESTROY => unsafe {
                RemoveWindowSubclass(hwnd, Some(mouse_activation), id);
                DefSubclassProc(hwnd, message, wparam, lparam)
            },
            _ => unsafe { DefSubclassProc(hwnd, message, wparam, lparam) },
        }
    }

    // GPUI's Win32 backend handles WM_MOUSEACTIVATE with MA_ACTIVATE.
    // A subclass lets the same window still receive clicks without taking focus.
    let handle = hwnd(window);
    if unsafe { SetWindowSubclass(handle, Some(mouse_activation), 1, 0) } == 0 {
        return Err(io::Error::other(
            "Could not install the passive window handler",
        ));
    }
    unsafe {
        let style = GetWindowLongPtrW(handle, GWL_EXSTYLE);
        SetWindowLongPtrW(handle, GWL_EXSTYLE, style | WS_EX_NOACTIVATE as isize);
    }
    Ok(())
}

pub fn sync_caption_theme(window: &Window) {
    use gpui_kit::WindowAppearance;
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};
    let dark = i32::from(matches!(window.appearance(), WindowAppearance::Dark | WindowAppearance::VibrantDark));
    unsafe {
        DwmSetWindowAttribute(hwnd(window), DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            (&dark as *const i32).cast(), size_of::<i32>() as u32);
    }
}

pub fn enable_resize_frame(window: &Window, caption: bool) -> io::Result<()> {
    let handle = hwnd(window);
    unsafe {
        let style = GetWindowLongPtrW(handle, GWL_STYLE);
        // GPUI's normal Windows style omits WS_CAPTION even with a native titlebar.
        let frame = WS_THICKFRAME | if caption { WS_CAPTION } else { 0 };
        SetWindowLongPtrW(handle, GWL_STYLE, style | frame as isize);
        if SetWindowPos(
            handle,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Constrains Windows' native resize loop (`WM_SIZING`) to keep the client area
/// proportional to `width / height`.
pub fn set_aspect_ratio_sizing(window: &Window, width: u32, height: u32) -> io::Result<()> {
    use windows_sys::Win32::Foundation::RECT;

    if width == 0 || height == 0 {
        return Ok(());
    }
    unsafe extern "system" fn aspect_sizing(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        data: usize,
    ) -> LRESULT {
        match message {
            WM_SIZING if data != 0 && lparam != 0 => {
                let (w_ratio, h_ratio) = unsafe { *(data as *const (u32, u32)) };
                let aspect = f64::from(w_ratio) / f64::from(h_ratio);
                let rect = unsafe { &mut *(lparam as *mut RECT) };
                let mut outer = RECT::default();
                let mut client = RECT::default();
                let (frame_w, frame_h) = if unsafe {
                    GetWindowRect(hwnd, &mut outer) != 0 && GetClientRect(hwnd, &mut client) != 0
                } {
                    (
                        (outer.right - outer.left) - (client.right - client.left),
                        (outer.bottom - outer.top) - (client.bottom - client.top),
                    )
                } else {
                    (0, 0)
                };
                let client_w = (rect.right - rect.left - frame_w).max(1);
                let client_h = (rect.bottom - rect.top - frame_h).max(1);
                match wparam as u32 {
                    WMSZ_LEFT | WMSZ_RIGHT => {
                        let next_h = ((f64::from(client_w) / aspect).round() as i32).max(1);
                        rect.bottom = rect.top + next_h + frame_h;
                    }
                    WMSZ_TOP | WMSZ_BOTTOM => {
                        let next_w = ((f64::from(client_h) * aspect).round() as i32).max(1);
                        rect.right = rect.left + next_w + frame_w;
                    }
                    WMSZ_TOPLEFT | WMSZ_TOPRIGHT | WMSZ_BOTTOMLEFT | WMSZ_BOTTOMRIGHT => {
                        let from_w = ((f64::from(client_w) / aspect).round() as i32).max(1);
                        let from_h = ((f64::from(client_h) * aspect).round() as i32).max(1);
                        let use_width = (from_w - client_h).abs() <= (from_h - client_w).abs();
                        let (target_w, target_h) = if use_width {
                            (client_w + frame_w, from_w + frame_h)
                        } else {
                            (from_h + frame_w, client_h + frame_h)
                        };
                        match wparam as u32 {
                            WMSZ_TOPLEFT => {
                                rect.left = rect.right - target_w;
                                rect.top = rect.bottom - target_h;
                            }
                            WMSZ_TOPRIGHT => {
                                rect.right = rect.left + target_w;
                                rect.top = rect.bottom - target_h;
                            }
                            WMSZ_BOTTOMLEFT => {
                                rect.left = rect.right - target_w;
                                rect.bottom = rect.top + target_h;
                            }
                            _ => {
                                rect.right = rect.left + target_w;
                                rect.bottom = rect.top + target_h;
                            }
                        }
                    }
                    _ => {}
                }
                1
            }
            WM_NCDESTROY => unsafe {
                RemoveWindowSubclass(hwnd, Some(aspect_sizing), id);
                if data != 0 {
                    drop(Box::from_raw(data as *mut (u32, u32)));
                }
                DefSubclassProc(hwnd, message, wparam, lparam)
            },
            _ => unsafe { DefSubclassProc(hwnd, message, wparam, lparam) },
        }
    }

    let handle = hwnd(window);
    let data = Box::into_raw(Box::new((width, height))) as usize;
    if unsafe { SetWindowSubclass(handle, Some(aspect_sizing), 2, data) } == 0 {
        unsafe { drop(Box::from_raw(data as *mut (u32, u32))) };
        return Err(io::Error::other(
            "Could not install the aspect-ratio sizing handler",
        ));
    }
    Ok(())
}

/// Switches a floating card window between Windows taskbar presence (`WS_EX_APPWINDOW`,
/// `WS_SYSMENU | WS_MINIMIZEBOX`) and a hidden-from-taskbar tool window (`WS_EX_TOOLWINDOW`).
pub fn set_taskbar_visible(window: &Window, show_in_taskbar: bool) -> io::Result<()> {
    let handle = hwnd(window);
    unsafe {
        let style = GetWindowLongPtrW(handle, GWL_STYLE);
        let next_style = if show_in_taskbar {
            style | (WS_SYSMENU | WS_MINIMIZEBOX) as isize
        } else {
            style & !(WS_MINIMIZEBOX as isize)
        };

        let ex = GetWindowLongPtrW(handle, GWL_EXSTYLE);
        let next_ex = if show_in_taskbar {
            (ex & !((WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE) as isize)) | WS_EX_APPWINDOW as isize
        } else {
            (ex & !(WS_EX_APPWINDOW as isize)) | WS_EX_TOOLWINDOW as isize
        };

        let style_changed = next_style != style;
        let ex_changed = next_ex != ex;
        if !style_changed && !ex_changed {
            return Ok(());
        }

        // Windows 11 Explorer evaluates taskbar eligibility (`WS_EX_APPWINDOW` vs
        // `WS_EX_TOOLWINDOW`) on ShowWindow; briefly hide/show when toggling a visible window.
        let visible_now = IsWindowVisible(handle) != 0;
        let was_fg = visible_now && GetForegroundWindow() == handle;
        if visible_now && ex_changed {
            ShowWindow(handle, SW_HIDE);
        }
        if style_changed {
            SetWindowLongPtrW(handle, GWL_STYLE, next_style);
        }
        if ex_changed {
            SetWindowLongPtrW(handle, GWL_EXSTYLE, next_ex);
        }
        if SetWindowPos(
            handle,
            null_mut(),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        if visible_now && ex_changed {
            ShowWindow(handle, if was_fg { SW_SHOW } else { SW_SHOWNOACTIVATE });
        }
    }
    Ok(())
}

pub fn toggle_maximize(window: &Window) {
    let handle = hwnd(window);
    unsafe {
        let command = if IsZoomed(handle) != 0 {
            SW_RESTORE
        } else {
            SW_MAXIMIZE
        };
        ShowWindow(handle, command);
    }
}

pub fn bring_to_front(window: &Window) {
    unsafe {
        SetWindowPos(
            hwnd(window),
            HWND_TOP,
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
}

pub fn engage_popup(window: &Window) -> bool {
    let handle = hwnd(window);
    unsafe {
        let style = GetWindowLongPtrW(handle, GWL_EXSTYLE);
        SetWindowLongPtrW(handle, GWL_EXSTYLE, style & !(WS_EX_NOACTIVATE as isize));
        SetForegroundWindow(handle);
        if has_foreground(window) {
            return true;
        }
        // Pane's popup activation joins the foreground input queue when Windows
        // denies activation from a background shortcut or hook.
        let ours = GetCurrentThreadId();
        let theirs = GetWindowThreadProcessId(foreground(), null_mut());
        let attached = theirs != 0 && theirs != ours && AttachThreadInput(ours, theirs, 1) != 0;
        BringWindowToTop(handle);
        SetForegroundWindow(handle);
        if attached {
            AttachThreadInput(ours, theirs, 0);
        }
    }
    has_foreground(window)
}

pub fn open(window: &Window, path: &Path) -> io::Result<()> {
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    let status = unsafe {
        ShellExecuteW(
            hwnd(window),
            std::ptr::null(),
            path.as_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    if status <= 32 {
        return Err(io::Error::other(format!("ShellExecuteW returned {status}")));
    }
    Ok(())
}

pub fn drag_file(owner: usize, path: &Path) -> windows::core::Result<()> {
    use windows::{
        Win32::{
            Foundation::HWND,
            System::{
                Com::IDataObject,
                Ole::{DROPEFFECT_COPY, IDropSource},
            },
            UI::Shell::{BHID_DataObject, IShellItem, SHCreateItemFromParsingName, SHDoDragDrop},
        },
        core::PCWSTR,
    };
    let path: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // GPUI initializes OLE on its Windows UI thread.
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(PCWSTR(path.as_ptr()), None)?;
        let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
        SHDoDragDrop(
            Some(HWND(owner as *mut _)),
            &data,
            None::<&IDropSource>,
            DROPEFFECT_COPY,
        )?;
    }
    Ok(())
}

pub fn startup_error(message: String, cx: &App) -> Task<()> {
    // MessageBoxW runs a nested Win32 message loop. Keep it off GPUI's UI thread
    // so it cannot dispatch tasks while the application is mutably borrowed.
    cx.background_spawn(async move { show_startup_message(message) })
}

pub fn show_startup_message(message: String) {
    let title: Vec<u16> = "spark233".encode_utf16().chain([0]).collect();
    let message: Vec<u16> = message.encode_utf16().chain([0]).collect();
    unsafe {
        MessageBoxW(
            null_mut(),
            message.as_ptr(),
            title.as_ptr(),
            MB_OK | MB_ICONERROR,
        )
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;
    use windows_sys::core::w;

    #[test]
    fn paste_rejects_a_closed_window_or_changed_owner_before_sending() {
        // Message-only windows do not become visible or receive foreground input.
        let target = unsafe {
            CreateWindowExW(
                0,
                w!("STATIC"),
                null(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                null_mut(),
                null_mut(),
                null(),
            )
        };
        assert!(!target.is_null());
        let mut paste = PasteTarget {
            target,
            process: std::process::id(),
            sequence: 0,
        };
        let same_owner = paste.check_window();
        paste.process = 0;
        let changed_owner = paste.send();
        assert_ne!(unsafe { DestroyWindow(target) }, 0);
        let closed_window = paste.send();

        assert!(same_owner.is_ok());
        assert_eq!(
            changed_owner.unwrap_err().to_string(),
            "The paste target belongs to a different process"
        );
        assert_eq!(
            closed_window.unwrap_err().to_string(),
            "The paste target closed"
        );
    }
}
