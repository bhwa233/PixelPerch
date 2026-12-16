use gpui_kit::{DisplayId, PlatformDisplay, Window};
use serde::{Deserialize, Serialize};
use std::{cell::Cell, fs, io, mem::size_of, path::PathBuf, rc::Rc, time::Instant};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{ClientToScreen, GetMonitorInfoW, HMONITOR, MONITORINFO},
    UI::{
        HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
        Input::KeyboardAndMouse::GetDoubleClickTime,
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::*,
    },
};

// Pane anchors the launcher on its preferred 60 DIP search row, with 8 DIP
// clearance from the work-area edges even when the results grow.
const SEARCH_HEIGHT: f32 = 60.;
const EDGE: f32 = 8.;

#[derive(Clone, Copy, Serialize, Deserialize)]
struct Anchor {
    monitor: uuid::Uuid,
    x: f32,
    y: f32,
}

pub enum DragEvent {
    Moved(POINT),
    Reset,
}

pub struct LauncherPosition {
    path: PathBuf,
    saved: Option<Anchor>,
    current: Option<(DisplayId, f32, f32)>,
}

pub(crate) struct Monitor {
    pub(crate) work: RECT,
    pub(crate) scale: f32,
}

impl Monitor {
    pub(crate) fn read(display: DisplayId) -> io::Result<Self> {
        let handle = u64::from(display) as HMONITOR;
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let (mut dpi, mut vertical) = (0, 0);
        unsafe {
            if GetMonitorInfoW(handle, &mut info) == 0 {
                return Err(io::Error::last_os_error());
            }
            let status = GetDpiForMonitor(handle, MDT_EFFECTIVE_DPI, &mut dpi, &mut vertical);
            if status < 0 {
                return Err(io::Error::other(format!(
                    "Could not read monitor DPI ({status:#x})"
                )));
            }
        }
        Ok(Self {
            work: info.rcWork,
            scale: dpi as f32 / 96.,
        })
    }

    fn size(&self) -> (f32, f32) {
        (
            (self.work.right - self.work.left) as f32 / self.scale,
            (self.work.bottom - self.work.top) as f32 / self.scale,
        )
    }

    fn move_window(&self, window: &Window, x: f32, y: f32, size: (f32, f32)) -> io::Result<()> {
        let (width, height) = self.size();
        let x = x.clamp(EDGE, (width - size.0 - EDGE).max(EDGE));
        let y = y.clamp(EDGE, (height - size.1 - EDGE).max(EDGE));
        let handle = super::hwnd(window);
        let mut frame = RECT::default();
        let mut content = POINT::default();
        if unsafe {
            GetWindowRect(handle, &mut frame) == 0 || ClientToScreen(handle, &mut content) == 0
        } {
            return Err(io::Error::last_os_error());
        }
        let ratio = self.scale / window.scale_factor();
        let frame_x = ((content.x - frame.left) as f32 * ratio).round() as i32;
        let frame_y = ((content.y - frame.top) as f32 * ratio).round() as i32;
        if unsafe {
            SetWindowPos(
                handle,
                std::ptr::null_mut(),
                self.work.left + (x * self.scale).round() as i32 - frame_x,
                self.work.top + (y * self.scale).round() as i32 - frame_y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }
}

impl LauncherPosition {
    pub fn load(path: PathBuf) -> crate::storage::Result<Self> {
        let saved = match fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            path,
            saved,
            current: None,
        })
    }

    pub fn reveal(
        &mut self,
        window: &Window,
        displays: &[Rc<dyn PlatformDisplay>],
        default: DisplayId,
        size: (f32, f32),
    ) -> io::Result<()> {
        let restored = self.saved.and_then(|saved| {
            let display = displays
                .iter()
                .find(|display| display.uuid().ok() == Some(saved.monitor))?;
            let monitor = Monitor::read(display.id()).ok()?;
            let (width, height) = monitor.size();
            (saved.x >= EDGE
                && saved.y >= EDGE
                && saved.x + size.0 <= width - EDGE
                && saved.y + SEARCH_HEIGHT <= height - EDGE)
                .then_some((display.id(), saved.x, saved.y))
        });
        self.current = Some(match restored {
            Some(position) => position,
            None => {
                let monitor = Monitor::read(default)?;
                let (width, height) = monitor.size();
                (
                    default,
                    (width - size.0) / 2.,
                    (height - SEARCH_HEIGHT) / 4.,
                )
            }
        });
        self.fit(window, size)
    }

    pub fn fit(&self, window: &Window, size: (f32, f32)) -> io::Result<()> {
        if let Some((display, x, y)) = self.current {
            Monitor::read(display)?.move_window(window, x, y, size)?;
        }
        Ok(())
    }

    pub fn record(
        &mut self,
        display: &dyn PlatformDisplay,
        origin: POINT,
        size: (f32, f32),
    ) -> crate::storage::Result<()> {
        let monitor = Monitor::read(display.id())?;
        let (width, height) = monitor.size();
        let x = ((origin.x - monitor.work.left) as f32 / monitor.scale)
            .clamp(EDGE, (width - size.0 - EDGE).max(EDGE));
        let y = ((origin.y - monitor.work.top) as f32 / monitor.scale)
            .clamp(EDGE, (height - size.1 - EDGE).max(EDGE));
        self.current = Some((display.id(), x, y));
        self.saved = Some(Anchor {
            monitor: display.uuid()?,
            x,
            y,
        });
        self.save()
    }

    pub fn reset(&mut self) -> crate::storage::Result<()> {
        self.saved = None;
        self.save()
    }

    fn save(&self) -> crate::storage::Result<()> {
        crate::storage::write_atomic(&self.path, &serde_json::to_vec_pretty(&self.saved)?)?;
        Ok(())
    }
}

struct DragState {
    send: async_channel::Sender<DragEvent>,
    start: Cell<Option<POINT>>,
    click: Cell<Option<(Instant, POINT)>>,
}

fn origin(window: HWND) -> Option<POINT> {
    let mut point = POINT::default();
    (unsafe { ClientToScreen(window, &mut point) } != 0).then_some(point)
}

pub fn listen(window: &Window) -> io::Result<async_channel::Receiver<DragEvent>> {
    unsafe extern "system" fn drag(
        hwnd: HWND,
        message: u32,
        wparam: WPARAM,
        lparam: LPARAM,
        id: usize,
        data: usize,
    ) -> LRESULT {
        let state = unsafe { &*(data as *const DragState) };
        match message {
            WM_NCLBUTTONDOWN if wparam == HTCAPTION as usize => {
                let press = POINT {
                    x: lparam as i16 as i32,
                    y: (lparam >> 16) as i16 as i32,
                };
                let double = state.click.take().is_some_and(|(time, previous)| unsafe {
                    time.elapsed().as_millis() <= u128::from(GetDoubleClickTime())
                        && (press.x - previous.x).abs() <= GetSystemMetrics(SM_CXDOUBLECLK)
                        && (press.y - previous.y).abs() <= GetSystemMetrics(SM_CYDOUBLECLK)
                });
                if double {
                    let _ = state.send.try_send(DragEvent::Reset);
                    return 0;
                }
                state.click.set(Some((Instant::now(), press)));
            }
            WM_NCLBUTTONDBLCLK if wparam == HTCAPTION as usize => {
                state.click.set(None);
                let _ = state.send.try_send(DragEvent::Reset);
                return 0;
            }
            WM_ENTERSIZEMOVE => state.start.set(origin(hwnd)),
            WM_EXITSIZEMOVE => {
                if let Some((start, end)) = state.start.take().zip(origin(hwnd))
                    && (start.x, start.y) != (end.x, end.y)
                {
                    state.click.set(None);
                    let _ = state.send.try_send(DragEvent::Moved(end));
                }
            }
            WM_NCDESTROY => unsafe {
                RemoveWindowSubclass(hwnd, Some(drag), id);
                drop(Box::from_raw(data as *mut DragState));
            },
            _ => {}
        }
        unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
    }

    let (send, receive) = async_channel::unbounded();
    let state = Box::new(DragState {
        send,
        start: Cell::new(None),
        click: Cell::new(None),
    });
    let pointer = Box::into_raw(state);
    if unsafe { SetWindowSubclass(super::hwnd(window), Some(drag), 1, pointer as usize) } == 0 {
        unsafe { drop(Box::from_raw(pointer)) };
        return Err(io::Error::last_os_error());
    }
    Ok(receive)
}
