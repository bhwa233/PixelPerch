use crate::storage::Result;
use gpui_kit::Window;
use libloading::Library;
use std::cell::Cell;
use std::io;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{WM_APP, WM_NCDESTROY};

const NOTIFICATION: u32 = WM_APP + 0x59;
thread_local! {
    static OWNER: Cell<usize> = const { Cell::new(0) };
    static LISTENERS: Cell<usize> = const { Cell::new(0) };
}

#[repr(i32)]
pub enum Mode {
    Clipboard,
    ClipboardWithSend,
}

pub struct PanelKeys {
    _library: Library,
    begin: unsafe extern "C" fn(HWND, u32, usize, i32, HWND) -> i32,
    end: unsafe extern "C" fn(),
    replay: unsafe extern "C" fn(),
    dispose: unsafe extern "C" fn(),
    hwnd: usize,
    generation: usize,
}

pub struct Press {
    generation: usize,
    code: usize,
}

impl PanelKeys {
    pub fn listen(window: &Window) -> Result<(Self, async_channel::Receiver<Press>)> {
        unsafe extern "system" fn notify(
            hwnd: HWND,
            message: u32,
            wparam: WPARAM,
            lparam: LPARAM,
            id: usize,
            data: usize,
        ) -> LRESULT {
            let sender = data as *mut async_channel::Sender<Press>;
            match message {
                NOTIFICATION => unsafe {
                    let _ = (*sender).try_send(Press {
                        generation: wparam,
                        code: lparam as usize,
                    });
                    0
                },
                WM_NCDESTROY => unsafe {
                    RemoveWindowSubclass(hwnd, Some(notify), id);
                    drop(Box::from_raw(sender));
                    DefSubclassProc(hwnd, message, wparam, lparam)
                },
                _ => unsafe { DefSubclassProc(hwnd, message, wparam, lparam) },
            }
        }

        let exe = std::env::current_exe()?;
        let library = unsafe { Library::new(exe.with_file_name("Pane.Native.dll")) }?;
        let begin = unsafe { *library.get(b"PanePanelKeysBeginForWindow\0")? };
        let end = unsafe { *library.get(b"PanePanelKeysEnd\0")? };
        let replay = unsafe { *library.get(b"PanePanelKeysReplay\0")? };
        let dispose = unsafe { *library.get(b"PanePanelKeysDispose\0")? };
        let (sender, receiver) = async_channel::unbounded::<Press>();
        let sender = Box::into_raw(Box::new(sender));
        let hwnd = super::hwnd(window);
        if unsafe { SetWindowSubclass(hwnd, Some(notify), 1, sender as usize) } == 0 {
            unsafe { drop(Box::from_raw(sender)) };
            return Err(io::Error::other("Could not attach the panel keyboard listener").into());
        }
        LISTENERS.set(LISTENERS.get() + 1);
        Ok((
            Self {
                _library: library,
                begin,
                end,
                replay,
                dispose,
                hwnd: hwnd as usize,
                generation: 0,
            },
            receiver,
        ))
    }

    pub fn begin(&mut self, source: usize, mode: Mode) -> bool {
        self.end();
        if source == 0 {
            return false;
        }
        let active = unsafe {
            (self.begin)(
                self.hwnd as HWND,
                NOTIFICATION,
                self.generation,
                mode as i32,
                source as HWND,
            )
        } != 0;
        if active {
            OWNER.set(self.hwnd);
        }
        active
    }

    pub fn owns_route(&self) -> bool {
        OWNER.get() == self.hwnd
    }

    pub fn end(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        if self.owns_route() {
            OWNER.set(0);
            unsafe { (self.end)() };
        }
    }

    pub fn replay(&mut self) {
        if self.owns_route() {
            unsafe { (self.replay)() };
            self.end();
        }
    }

    pub fn code(&self, press: Press) -> Option<(usize, usize)> {
        (self.owns_route() && press.generation == self.generation)
            .then_some((press.code & 0xff, press.code >> 8))
    }
}

impl Drop for PanelKeys {
    fn drop(&mut self) {
        self.end();
        LISTENERS.set(LISTENERS.get() - 1);
        if LISTENERS.get() == 0 {
            unsafe { (self.dispose)() };
        }
    }
}
