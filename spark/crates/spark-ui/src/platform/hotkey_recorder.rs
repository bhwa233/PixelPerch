use crate::settings::HotkeySpec;
use gpui_kit::Window;
use std::{cell::RefCell, io, rc::Rc};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::*;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub enum Event {
    Recorded(HotkeySpec),
    ModifierRequired,
    Cancelled,
}

#[derive(Clone, Copy)]
enum Tap {
    Down(u32, bool),
    Released(u32, u32),
}

struct Capture {
    double_tap: bool,
    tap: Option<Tap>,
}

impl Capture {
    fn key(&mut self, vk: u32, down: bool, flags: usize) -> Option<Event> {
        if down && vk == u32::from(VK_ESCAPE) {
            return Some(Event::Cancelled);
        }
        let side = match vk as u16 {
            VK_SHIFT => unsafe { MapVirtualKeyW((flags >> 16 & 0xff) as u32, MAPVK_VSC_TO_VK_EX) },
            VK_CONTROL => u32::from(if flags & (1 << 24) == 0 {
                VK_LCONTROL
            } else {
                VK_RCONTROL
            }),
            VK_MENU => u32::from(if flags & (1 << 24) == 0 {
                VK_LMENU
            } else {
                VK_RMENU
            }),
            _ => vk,
        };
        let time = unsafe { GetMessageTime() } as u32;
        if (0xA0..=0xA5).contains(&side) {
            if !self.double_tap || (down && flags & (1 << 30) != 0) {
                return None;
            }
            if down {
                let other_modifier = (0xA0..=0xA5).any(|key| key != side && held(key as u16))
                    || held(VK_LWIN)
                    || held(VK_RWIN);
                if other_modifier {
                    self.tap = None;
                } else {
                    // Pane allows 500 ms between the first release and the next press
                    // when recording, with no limit on how long either press is held.
                    let second = matches!(self.tap, Some(Tap::Released(key, released))
                        if key == side && time.wrapping_sub(released) <= 500);
                    self.tap = Some(Tap::Down(side, second));
                }
            } else if let Some(Tap::Down(key, second)) = self.tap
                && side == key
            {
                self.tap = Some(Tap::Released(key, time));
                if second {
                    self.tap = None;
                    return Some(Event::Recorded(HotkeySpec::new(0, key)));
                }
            }
            return None;
        }

        if !down || flags & (1 << 30) != 0 {
            return None;
        }
        self.tap = None;
        if matches!(vk as u16, VK_SHIFT | VK_LWIN | VK_RWIN) {
            return None;
        }
        let mut modifiers = 0;
        for (key, bit) in [
            (VK_CONTROL, MOD_CONTROL),
            (VK_MENU, MOD_ALT),
            (VK_SHIFT, MOD_SHIFT),
            (VK_LWIN, MOD_WIN),
            (VK_RWIN, MOD_WIN),
        ] {
            if held(key) {
                modifiers |= bit;
            }
        }
        let spec = HotkeySpec::new(modifiers, vk);
        Some(if !spec.is_combination() {
            Event::ModifierRequired
        } else {
            Event::Recorded(spec)
        })
    }
}

fn held(key: u16) -> bool {
    unsafe { GetKeyState(i32::from(key)) < 0 }
}

#[derive(Default)]
struct State {
    capture: Option<Capture>,
    generation: usize,
}

pub struct Recorder(Rc<RefCell<State>>);

struct Listener {
    state: Rc<RefCell<State>>,
    sender: async_channel::Sender<(usize, Event)>,
}

unsafe extern "system" fn record_key(
    hwnd: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    id: usize,
    data: usize,
) -> LRESULT {
    let listener = unsafe { &*(data as *const Listener) };
    if message == WM_NCDESTROY {
        unsafe {
            RemoveWindowSubclass(hwnd, Some(record_key), id);
            drop(Box::from_raw(data as *mut Listener));
            return DefSubclassProc(hwnd, message, wparam, lparam);
        }
    }
    {
        let mut state = listener.state.borrow_mut();
        if let Some(capture) = &mut state.capture {
            let key_message =
                matches!(message, WM_KEYDOWN | WM_KEYUP | WM_SYSKEYDOWN | WM_SYSKEYUP);
            let event = match message {
                WM_KEYDOWN | WM_SYSKEYDOWN => capture.key(wparam as u32, true, lparam as usize),
                WM_KEYUP | WM_SYSKEYUP => capture.key(wparam as u32, false, lparam as usize),
                WM_ACTIVATE if wparam & 0xffff == 0 => Some(Event::Cancelled),
                WM_SHOWWINDOW if wparam == 0 => Some(Event::Cancelled),
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_KILLFOCUS => Some(Event::Cancelled),
                _ => None,
            };
            if let Some(event) = event {
                if matches!(event, Event::Cancelled) {
                    state.capture = None;
                }
                let _ = listener.sender.try_send((state.generation, event));
            }
            if key_message {
                return 0;
            }
        }
    }
    unsafe { DefSubclassProc(hwnd, message, wparam, lparam) }
}

impl Recorder {
    pub fn listen(window: &Window) -> io::Result<(Self, async_channel::Receiver<(usize, Event)>)> {
        let state = Rc::new(RefCell::new(State::default()));
        let (sender, receiver) = async_channel::unbounded();
        let listener = Box::into_raw(Box::new(Listener {
            state: state.clone(),
            sender,
        }));
        if unsafe { SetWindowSubclass(super::hwnd(window), Some(record_key), 1, listener as usize) }
            == 0
        {
            unsafe { drop(Box::from_raw(listener)) };
            return Err(io::Error::last_os_error());
        }
        Ok((Self(state), receiver))
    }

    pub fn start(&self, double_tap: bool) {
        let mut state = self.0.borrow_mut();
        state.generation = state.generation.wrapping_add(1);
        state.capture = Some(Capture {
            double_tap,
            tap: None,
        });
    }

    pub fn stop(&self) {
        let mut state = self.0.borrow_mut();
        state.generation = state.generation.wrapping_add(1);
        state.capture = None;
    }

    pub fn is_current(&self, generation: usize) -> bool {
        self.0.borrow().generation == generation
    }
}
