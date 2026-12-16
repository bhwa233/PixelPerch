use gpui_kit::Window;
use std::io;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::UI::Shell::{
    DefSubclassProc, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE,
    NIM_SETVERSION, NIN_SELECT, NOTIFYICON_VERSION_4, NOTIFYICONDATAW, RemoveWindowSubclass,
    SetWindowSubclass, Shell_NotifyIconW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const CALLBACK: u32 = WM_APP + 1;
const UNINSTALL: u32 = WM_APP + 2;
const TRAY_ICON_ID: u32 = 1;
// shellapi.h defines NIN_KEYSELECT as NIN_SELECT | NINF_KEY.
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;

#[derive(Clone)]
pub enum Command {
    OpenMenu(i32, i32),
    Launcher,
    Clipboard,
    Notes,
    Screenshots,
    Settings,
    Quit,
}

struct State {
    icon: HICON,
    taskbar: u32,
    actions: async_channel::Sender<Command>,
}

impl State {
    fn data(&self, hwnd: HWND) -> NOTIFYICONDATAW {
        let mut data = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_ICON_ID,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: CALLBACK,
            hIcon: self.icon,
            ..Default::default()
        };
        for (slot, unit) in data.szTip.iter_mut().zip("spark233".encode_utf16()) {
            *slot = unit;
        }
        data
    }

    fn register(&self, hwnd: HWND) -> bool {
        let mut data = self.data(hwnd);
        unsafe {
            if Shell_NotifyIconW(NIM_ADD, &data) == 0 {
                return false;
            }
            data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            Shell_NotifyIconW(NIM_SETVERSION, &data);
        }
        true
    }
}

unsafe extern "system" fn window_message(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let state = data as *mut State;
    unsafe {
        if message == WM_NCDESTROY || message == UNINSTALL {
            RemoveWindowSubclass(hwnd, Some(window_message), id);
            let state = Box::from_raw(state);
            Shell_NotifyIconW(NIM_DELETE, &state.data(hwnd));
            DestroyIcon(state.icon);
        } else if (*state).taskbar != 0 && message == (*state).taskbar {
            (*state).register(hwnd);
            return 0;
        } else if message == CALLBACK {
            match (lparam as u32) & 0xffff {
                WM_CONTEXTMENU | WM_RBUTTONUP => {
                    let mut cursor = POINT::default();
                    GetCursorPos(&mut cursor);
                    let _ = (*state)
                        .actions
                        .try_send(Command::OpenMenu(cursor.x, cursor.y));
                }
                NIN_SELECT | NIN_KEYSELECT | WM_LBUTTONUP => {
                    let _ = (*state).actions.try_send(Command::Launcher);
                }
                _ => {}
            }
            return 0;
        }
        DefSubclassProc(hwnd, message, wparam, lparam)
    }
}

pub fn install(window: &Window) -> io::Result<async_channel::Receiver<Command>> {
    let artwork = include_bytes!("../../../../assets/pane.ico");
    let len = u32::from_le_bytes(artwork[14..18].try_into().expect("ICO entry size"));
    let offset = u32::from_le_bytes(artwork[18..22].try_into().expect("ICO entry offset")) as usize;
    let icon = unsafe {
        CreateIconFromResourceEx(
            artwork[offset..].as_ptr(),
            len,
            1,
            0x00030000,
            0,
            0,
            LR_DEFAULTCOLOR,
        )
    };
    if icon.is_null() {
        return Err(io::Error::last_os_error());
    }
    let (actions, events) = async_channel::unbounded();
    let hwnd = super::hwnd(window);
    let state = Box::new(State {
        icon,
        taskbar: unsafe { RegisterWindowMessageW(windows_sys::core::w!("TaskbarCreated")) },
        actions,
    });
    let state = Box::into_raw(state);
    unsafe {
        if SetWindowSubclass(hwnd, Some(window_message), 1, state as usize) == 0 {
            DestroyIcon(icon);
            drop(Box::from_raw(state));
            return Err(io::Error::other(
                "Could not install the notification area handler",
            ));
        }
        // Explorer can still be starting when Pane launches at sign-in.
        // The TaskbarCreated broadcast registers the icon when it is ready.
        (*state).register(hwnd);
    }
    Ok(events)
}

pub fn remove(window: &Window) {
    unsafe { SendMessageW(super::hwnd(window), UNINSTALL, 0, 0) };
}
