use std::{
    io,
    ptr::{null, null_mut},
};
use windows_sys::{
    Win32::{
        Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
        Graphics::Gdi::{
            ClientToScreen, CreateSolidBrush, DeleteObject, EnumDisplayMonitors, GetMonitorInfoW,
            HBRUSH, HDC, HMONITOR, MONITORINFO, ScreenToClient,
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

const CLASS: windows_sys::core::PCWSTR = w!("Spark233CardDesktopTrigger");
const SUBCLASS: usize = 6;

pub enum Event {
    Open(POINT),
    Refresh,
}

struct State {
    taskbar_created: u32,
    send: async_channel::Sender<Event>,
}

pub struct Trigger {
    owner: HWND,
    instance: HINSTANCE,
    brush: HBRUSH,
    windows: Vec<HWND>,
    state: Box<State>,
}

impl Trigger {
    pub fn install(owner: HWND) -> io::Result<(Self, async_channel::Receiver<Event>)> {
        let (send, events) = async_channel::unbounded();
        unsafe {
            let instance = GetWindowLongPtrW(owner, GWLP_HINSTANCE) as HINSTANCE;
            let brush = CreateSolidBrush(0x00888A8D);
            if brush.is_null() {
                return Err(io::Error::last_os_error());
            }
            let class = WNDCLASSW {
                lpfnWndProc: Some(window_message),
                hInstance: instance,
                hCursor: LoadCursorW(null_mut(), IDC_HAND),
                hbrBackground: brush,
                lpszClassName: CLASS,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                let error = io::Error::last_os_error();
                DeleteObject(brush);
                return Err(error);
            }
            let trigger = Self {
                owner,
                instance,
                brush,
                windows: Vec::new(),
                state: Box::new(State {
                    taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                    send,
                }),
            };
            if SetWindowSubclass(
                owner,
                Some(shell_message),
                SUBCLASS,
                trigger.state.as_ref() as *const State as usize,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            Ok((trigger, events))
        }
    }

    pub fn refresh(&mut self, enabled: bool) -> io::Result<()> {
        self.refresh_on(enabled.then(desktop_view).flatten())
    }

    fn refresh_on(&mut self, parent: Option<HWND>) -> io::Result<()> {
        for window in self.windows.drain(..) {
            unsafe { DestroyWindow(window) };
        }
        let Some(parent) = parent else {
            return Ok(());
        };
        let mut monitors: Vec<(RECT, u32)> = Vec::new();
        unsafe {
            if EnumDisplayMonitors(
                null_mut(),
                null(),
                Some(collect_monitor),
                (&mut monitors as *mut Vec<_>) as LPARAM,
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            for (work, dpi) in monitors {
                // The existing trigger is centered at the work-area top and measures 120×8 DIPs.
                let dip = |value: u32| (value * dpi).div_ceil(96) as i32;
                let mut origin = POINT {
                    x: work.left + (work.right - work.left - dip(120)) / 2,
                    y: work.top + dip(2),
                };
                if ScreenToClient(parent, &mut origin) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let window = CreateWindowExW(
                    WS_EX_NOACTIVATE,
                    CLASS,
                    null(),
                    WS_CHILD | WS_VISIBLE,
                    origin.x,
                    origin.y,
                    dip(120),
                    dip(8),
                    parent,
                    null_mut(),
                    self.instance,
                    (self.state.as_ref() as *const State).cast(),
                );
                if window.is_null() {
                    return Err(io::Error::last_os_error());
                }
                self.windows.push(window);
            }
        }
        Ok(())
    }
}

impl Drop for Trigger {
    fn drop(&mut self) {
        let _ = self.refresh(false);
        unsafe {
            RemoveWindowSubclass(self.owner, Some(shell_message), SUBCLASS);
            UnregisterClassW(CLASS, self.instance);
            DeleteObject(self.brush);
        }
    }
}

unsafe extern "system" fn window_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    unsafe {
        match message {
            WM_NCCREATE => {
                let create = &*(lparam as *const CREATESTRUCTW);
                SetWindowLongPtrW(window, GWLP_USERDATA, create.lpCreateParams as isize);
            }
            WM_MOUSEACTIVATE => return MA_NOACTIVATE as LRESULT,
            WM_LBUTTONUP => {
                let state = &*(GetWindowLongPtrW(window, GWLP_USERDATA) as *const State);
                let mut point = POINT {
                    x: lparam as i16 as i32,
                    y: (lparam >> 16) as i16 as i32,
                };
                if ClientToScreen(window, &mut point) != 0 {
                    let _ = state.send.try_send(Event::Open(point));
                }
                return 0;
            }
            _ => {}
        }
        DefWindowProcW(window, message, wparam, lparam)
    }
}

unsafe extern "system" fn shell_message(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    unsafe {
        let state = &*(data as *const State);
        if message == WM_NCDESTROY {
            RemoveWindowSubclass(window, Some(shell_message), id);
        } else if (message == state.taskbar_created && message != 0)
            || message == WM_DISPLAYCHANGE
            || (message == WM_SETTINGCHANGE && wparam == SPI_SETWORKAREA as usize)
        {
            let _ = state.send.try_send(Event::Refresh);
        }
        DefSubclassProc(window, message, wparam, lparam)
    }
}

unsafe extern "system" fn collect_monitor(
    monitor: HMONITOR,
    _: HDC,
    _: *mut RECT,
    data: LPARAM,
) -> i32 {
    unsafe {
        let monitors = &mut *(data as *mut Vec<(RECT, u32)>);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(monitor, &mut info) == 0 {
            return 0;
        }
        let (mut dpi, mut vertical) = (0, 0);
        if GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut vertical) < 0 {
            return 0;
        }
        monitors.push((info.rcWork, dpi));
        1
    }
}

fn desktop_view() -> Option<HWND> {
    unsafe {
        let shell = GetShellWindow();
        if shell.is_null() {
            return None;
        }
        let view = FindWindowExW(shell, null_mut(), w!("SHELLDLL_DefView"), null());
        if !view.is_null() {
            return Some(view);
        }
        let mut search = ShellView::default();
        GetWindowThreadProcessId(shell, &mut search.pid);
        EnumWindows(Some(find_worker), (&mut search as *mut ShellView) as LPARAM);
        (!search.view.is_null()).then_some(search.view)
    }
}

#[derive(Default)]
struct ShellView {
    pid: u32,
    view: HWND,
}

unsafe extern "system" fn find_worker(window: HWND, data: LPARAM) -> i32 {
    unsafe {
        let search = &mut *(data as *mut ShellView);
        let mut pid = 0;
        GetWindowThreadProcessId(window, &mut pid);
        let mut class = [0u16; 32];
        let len = GetClassNameW(window, class.as_mut_ptr(), class.len() as i32);
        if pid == search.pid && String::from_utf16_lossy(&class[..len as usize]) == "WorkerW" {
            search.view = FindWindowExW(window, null_mut(), w!("SHELLDLL_DefView"), null());
        }
        i32::from(search.view.is_null())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows_sys::Win32::Foundation::RECT;

    #[test]
    #[ignore = "creates native child windows on an isolated desktop using Pane.Native.dll"]
    fn trigger_preserves_click_position_and_rebuilds_its_child_windows() {
        let path = std::env::var_os("PANE_TEST_MOUSE_NATIVE").unwrap();
        unsafe {
            let library = libloading::Library::new(path).unwrap();
            let enter = library
                .get::<unsafe extern "C" fn() -> i32>(b"PaneEnterTestDesktop\0")
                .unwrap();
            let leave = library
                .get::<unsafe extern "C" fn()>(b"PaneLeaveTestDesktop\0")
                .unwrap();
            assert_ne!(enter(), 0);
            struct Desktop(unsafe extern "C" fn());
            impl Drop for Desktop {
                fn drop(&mut self) {
                    unsafe { (self.0)() };
                }
            }
            let _desktop = Desktop(*leave);
            let owner = CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                w!("Card desktop fixture"),
                WS_POPUP,
                0,
                0,
                400,
                200,
                null_mut(),
                null_mut(),
                null_mut(),
                null(),
            );
            assert!(!owner.is_null());
            struct Window(HWND);
            impl Drop for Window {
                fn drop(&mut self) {
                    unsafe { DestroyWindow(self.0) };
                }
            }
            let _window = Window(owner);
            let (mut trigger, events) = Trigger::install(owner).unwrap();
            trigger.refresh_on(Some(owner)).unwrap();
            let child = trigger.windows[0];
            assert_eq!(GetParent(child), owner);
            assert_eq!(
                SendMessageW(child, WM_MOUSEACTIVATE, 0, 0),
                MA_NOACTIVATE as isize
            );

            let mut rectangle = RECT::default();
            assert_ne!(GetWindowRect(child, &mut rectangle), 0);
            SendMessageW(child, WM_LBUTTONUP, 0, (2 << 16) | 8);
            match events.try_recv().unwrap() {
                Event::Open(point) => {
                    assert_eq!((point.x, point.y), (rectangle.left + 8, rectangle.top + 2))
                }
                _ => panic!("click did not produce a card desktop event"),
            }
            trigger.refresh(false).unwrap();
            assert_eq!(IsWindow(child), 0);
            assert!(trigger.windows.is_empty());

            let taskbar = RegisterWindowMessageW(w!("TaskbarCreated"));
            SendMessageW(owner, taskbar, 0, 0);
            assert!(matches!(events.try_recv().unwrap(), Event::Refresh));
            trigger.refresh_on(Some(owner)).unwrap();
            let rebuilt = trigger.windows[0];
            assert_eq!(GetParent(rebuilt), owner);
            drop(trigger);
            assert_eq!(IsWindow(rebuilt), 0);
        }
    }
}
