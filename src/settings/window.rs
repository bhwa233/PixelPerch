//! The Settings window: a normal app window with Windows 11 acrylic glass,
//! one searchable document, a category directory, and rows of switches, choices
//! and sliders grouped into glass cards. Every change is
//! written straight into config.toml, which the island already watches, so
//! it applies live.

use std::cell::Cell;
use std::sync::mpsc::Receiver;
use super::protocol::{Request, Response, Kind};
use super::model::{apply_remote, matching_rows};
use crate::window::hotkeys::Hotkey;
use serde_json::{Value, json};
use std::ops::Range;
use std::time::{Duration, Instant};

use windows::Foundation::Numerics::Vector2;
use windows::UI::Composition::Desktop::DesktopWindowTarget;
use windows::UI::Composition::{CompositionDrawingSurface, CompositionStretch, SpriteVisual};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DWMSBT_MAINWINDOW, DWMWA_CAPTION_COLOR, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_TEXT_COLOR, DWMWA_USE_IMMERSIVE_DARK_MODE,
    DwmExtendFrameIntoClientArea,
    DwmSetWindowAttribute,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::WinRT::Composition::ICompositorDesktopInterop;
use windows::Win32::UI::Controls::{MARGINS, EM_SETCUEBANNER};
use windows::Win32::Graphics::Gdi::{HDC, ScreenToClient, HFONT, HGDIOBJ, CreateFontW, DeleteObject, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, GetStockObject, DEFAULT_GUI_FONT, DC_BRUSH, SetBkColor, SetTextColor, SetDCBrushColor};
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, TME_LEAVE, TRACKMOUSEEVENT, TrackMouseEvent, GetKeyState, SetFocus, VK_CONTROL, VK_MENU, VK_SHIFT, VK_LWIN, VK_RWIN};
use windows::Win32::UI::Shell::{ShellExecuteW, SetWindowSubclass, DefSubclassProc};
use windows::Win32::UI::WindowsAndMessaging::{WS_CHILD, WS_TABSTOP, WS_EX_CLIENTEDGE, WS_EX_LAYERED, SetLayeredWindowAttributes, LWA_ALPHA, WINDOW_STYLE, HMENU, ES_AUTOHSCROLL, EN_CHANGE, WM_COMMAND, WM_CTLCOLOREDIT, WM_SETFONT, WM_KEYDOWN, WM_SYSKEYDOWN, WM_SYSCHAR, WM_CHAR, WM_APP, GetWindowTextW, SendMessageW, PostMessageW, GetParent, GetForegroundWindow, SW_HIDE, SW_SHOWNA};
use windows::Win32::UI::WindowsAndMessaging::{
    CS_HREDRAW, CS_VREDRAW, KillTimer, SetTimer, WM_TIMER, HWND_NOTOPMOST, HWND_TOPMOST, SWP_NOMOVE, SWP_NOSIZE, CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DestroyWindow, GWLP_USERDATA, GetClientRect,
    GetSystemMetrics, GetWindowLongPtrW, HICON, IDC_ARROW, IMAGE_ICON, IsIconic, LR_DEFAULTCOLOR, LoadCursorW, LoadIconW, LoadImageW, MINMAXINFO,
    SM_CXSMICON, SM_CYSMICON, RegisterClassExW, SW_RESTORE, SW_SHOWNORMAL,
    SWP_NOACTIVATE, SWP_NOZORDER, SetForegroundWindow, SetWindowLongPtrW, SetWindowPos, SetWindowTextW, ShowWindow, WM_ACTIVATE, WM_CAPTURECHANGED,
    WM_CLOSE, WM_DPICHANGED, WM_GETMINMAXINFO, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY,
    WM_SIZE, WNDCLASSEXW, WS_EX_NOREDIRECTIONBITMAP, WS_OVERLAPPEDWINDOW,
};
use windows::core::{BOOL, HSTRING, Interface, PCWSTR, Result, w};

use super::apps::{self, AppsHit};
use super::calendars::{self, CalHit, PROVIDERS};
use super::edit::{SaveError, toml_array, toml_string};
use crate::calendar::feeds::{self, Check};
use super::model::{Control, Page, Row, cards, chosen_language, languages, needs, pages, slider_toml, slider_value, toggle_panel};
use super::widgets::{self, INSET, Look, Pointer, R_CARD, R_CONTROL, WHITE, faint, ink, lit};
use crate::backup;
use crate::config::{self, Config, Rgba, Theme};
use crate::i18n::{tr, trf};
use crate::layout::RectF;
use crate::log;
use crate::render::device::RenderDevice;
use crate::update::Status;
use crate::ui::painter::{Align, Painter, TextCache, TextStyle, draw_on};
use crate::ui::touch;

const CLASS: PCWSTR = w!("PixelPerchSettings");
const START_W: f32 = 940.0;
const START_H: f32 = 660.0;
const MIN_W: f32 = 780.0;
const MIN_H: f32 = 520.0;
const SIDEBAR_W: f32 = 236.0;
const PAD: f32 = 32.0;
/// Where the page's title and the line under it sit.
const TITLE_Y: f32 = 26.0;
const SUBTITLE_Y: f32 = 64.0;
/// The colour of what went wrong.
const TROUBLE: Rgba = Rgba(0xFF, 0x8A, 0x8A, 0xFF);
/// Where the page's cards start to show (they scroll under the title).
const TOP: f32 = 86.0;
const SECTION_HEAD: f32 = 84.0;
const SECTION_GAP: f32 = 30.0;
const FOOT: f32 = 32.0;
const TIMER_REMOTE: usize = 4;
const WM_INPUT_KEY: u32 = WM_APP + 0x71;
const WM_FILTER: u32 = WM_APP + 0x72;
const SEARCH_ID: usize = 101;
const EDIT_ID: usize = 102;
/// Pages get no wider than this, however wide the window.
const CONTENT_MAX_W: f32 = 1400.0;
/// Between two cards.
const CARD_GAP: f32 = 18.0;
/// Room left under the last card when scrolled to the end.
const BOTTOM_ROOM: f32 = 28.0;
const WHEEL_STEP: f32 = 60.0;
/// The sidebar's pages: where the first is, how far apart, how tall.
const NAV_TOP: f32 = 82.0;
const NAV_STEP: f32 = 40.0;
const NAV_H: f32 = 36.0;
/// From the window's side to a sidebar line.
const NAV_X: f32 = 8.0;
/// A sidebar line's icon, and the accent bar of the chosen one.
const NAV_ICON: f32 = 16.0;
const NAV_BAR_W: f32 = 3.0;
const NAV_BAR_H: f32 = 16.0;
/// The Support link's gap from the sidebar's foot, and its heart's colour.
const SUPPORT_FOOT: f32 = 16.0;
const SUPPORT_PINK: Rgba = Rgba(0xE0, 0x4F, 0x8A, 0xFF);
/// The island preview at the top of Appearance.
const PREVIEW_H: f32 = 122.0;
/// Windows' message when the pointer leaves the window.
const WM_MOUSELEAVE: u32 = 0x02A3;
/// Set in a mouse message's wparam while the left button is down.
const MK_LBUTTON: usize = 0x0001;

thread_local! {
    /// The open window, so the tray brings it forward instead of opening a second.
    static OPEN: Cell<isize> = const { Cell::new(0) };
    /// Guards against Win32 synchronous re-entrancy (`SetWindowPos`,
    /// `ReleaseCapture`, `DestroyWindow`) creating an aliased `&mut Win`.
    static BUSY: Cell<bool> = const { Cell::new(false) };
    static PENDING_DESTROY: Cell<bool> = const { Cell::new(false) };
}

#[derive(Clone, Debug)]
pub(super) enum Hit {
    Nav(usize),
    Toggle(&'static str, &'static str, bool),
    Choice(&'static str, &'static str, &'static str),
    Language(&'static str),
    Slider(usize, usize, RectF),
    Remote(String, Value),
    Edit(usize, usize),
    ClearSearch,
    SaveEdit,
    CancelEdit,
    EditOption(Value),
    Scrollbar(RectF),
    Retry,
    Panel(&'static str, bool),
    Theme(String),
    Unmute(String),
    /// Keep the clipboard copies of this app again.
    Unskip(String),
    OpenData,
    OpenConfig,
    /// Save a backup, choose one, put the chosen one in place, or not.
    Export,
    ChooseBackup,
    Restore,
    ForgetBackup,
    Project,
    Support,
    Channel,
    CheckUpdate,
    PauseUpdate,
    InstallUpdate,
    Cal(CalHit),
    Apps(AppsHit),
}

/// Looks again while a calendar link is being checked.
const TIMER_CHECK: usize = 1;
/// Looks again while the apps on this PC are being read.
const TIMER_APPS: usize = 2;
const CHECK_MS: u32 = 250;
/// Redraws a switch while it slides.
const TIMER_SLIDE: usize = 3;
/// Looks again while Windows' dialog for a backup is up.
const TIMER_BACKUP: usize = 4;
const SLIDE_FRAME_MS: u32 = 15;

struct Win {
    hwnd: HWND,
    dev: RenderDevice,
    _target: DesktopWindowTarget,
    content: SpriteVisual,
    surface: CompositionDrawingSurface,
    text: TextCache,
    view: View,
    hits: Vec<(RectF, Hit)>,
    /// A finger down: where, its last height, and whether it has dragged.
    finger: Option<((f32, f32), f32, bool)>,
    /// Windows will say when the mouse leaves.
    tracking: bool,
    scale: f32,
    search: HWND,
    input: HWND,
    remote: Option<Receiver<std::result::Result<Response, String>>>,
    thumb_drag: Option<(f32, f32)>,
    requests: std::collections::VecDeque<Request>,
    remote_id: String,
    remote_recording: bool,
    input_font: HFONT,
    /// The title bar and Mica are light.
    light: bool,
}

/// What the window shows, and everything needed to draw it.
struct View {
    pages: Vec<Page>,
    page: usize,
    cfg: Config,
    scroll: f32,
    query: String,
    before_search: f32,
    nav_scroll: f32,
    editor: Option<Editor>,
    status: Option<String>,
    remote_busy: bool,
    pending_section: Option<String>,
    /// Slider being dragged: (row index, track, value shown).
    drag: Option<(usize, usize, RectF, f32)>,
    /// Whose steps "Your calendars" shows.
    provider: usize,
    /// What the last Paste link found wrong.
    apps_said: Option<&'static str>,
    /// The mouse, for what lights up under it.
    ptr: Pointer,
    /// The client area in DIPs.
    size: (f32, f32),
    /// The switch flipped last: its table, key, the side it went to, and when.
    flip: Option<(&'static str, &'static str, bool, Instant)>,
}

struct Editor {
    page: usize,
    row: usize,
    title: String,
    value: String,
    hotkey: bool,
    options: Vec<(String, Value)>,
    error: Option<String>,
    option_scroll: usize,
    saving: bool,
    save_id: String,
    ready: bool,
}

struct SectionLayout {
    page: usize,
    y: f32,
    height: f32,
    preview: bool,
    rows: Vec<(usize, f32, f32, bool, bool)>,
}

/// Native edit controls provide IME, selection, clipboard and accessibility.
unsafe extern "system" fn input_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM, id: usize, _: usize) -> LRESULT {
    let ctrl = unsafe { GetKeyState(0x11) } < 0;
    if msg == WM_KEYDOWN && ctrl && wp.0 == b'A' as usize {
        unsafe { SendMessageW(hwnd, 0x00b1, Some(WPARAM(0)), Some(LPARAM(-1))); }
        return LRESULT(0);
    }
    if msg == WM_KEYDOWN && (wp.0 == 0x1b || (id == EDIT_ID && wp.0 == 0x0d) || (ctrl && wp.0 == b'F' as usize)) {
        if let Ok(parent) = unsafe { GetParent(hwnd) } {
            let _ = unsafe { PostMessageW(Some(parent), WM_INPUT_KEY, wp, LPARAM(id as isize)) };
        }
        return LRESULT(0);
    }
    // Notifications can arrive inside SetWindowPos/SetWindowText. Queue them.
    if msg == WM_CHAR && (wp.0 == 0x1b || wp.0 == 0x0d) { return LRESULT(0); }
    unsafe { DefSubclassProc(hwnd, msg, wp, lp) }
}

fn input_text(hwnd: HWND) -> String {
    let mut text = vec![0u16; 8193];
    let len = unsafe { GetWindowTextW(hwnd, &mut text) };
    String::from_utf16_lossy(&text[..len.max(0) as usize])
}

fn new_input(parent: HWND, id: usize) -> Result<HWND> {
    unsafe {
        let hwnd = CreateWindowExW(WS_EX_CLIENTEDGE | WS_EX_LAYERED, w!("EDIT"), w!(""), WS_CHILD | WS_TABSTOP | WINDOW_STYLE(ES_AUTOHSCROLL as u32), 0, 0, 1, 1, Some(parent), Some(HMENU(id as *mut _)), None, None)?;
        // The composition host has no GDI redirection surface. Give EDIT its own
        // opaque surface so Windows can display the caret, text and selection.
        SetLayeredWindowAttributes(hwnd, windows::Win32::Foundation::COLORREF(0), 255, LWA_ALPHA)?;
        SendMessageW(hwnd, WM_SETFONT, Some(WPARAM(GetStockObject(DEFAULT_GUI_FONT).0 as usize)), Some(LPARAM(0)));
        SendMessageW(hwnd, 0x00c5, Some(WPARAM(8192)), Some(LPARAM(0))); // EM_SETLIMITTEXT
        SetWindowSubclass(hwnd, Some(input_proc), id, 0).ok()?;
        Ok(hwnd)
    }
}

pub fn open_section(dev: &RenderDevice, title: &str) {
    open(dev);
    if let Some(win) = state(HWND(OPEN.get() as *mut _)) {
        win.view.pending_section = Some(title.into());
        win.redraw();
    }
}

/// Opens the Settings window, or brings it forward if it is already open.
pub fn open(dev: &RenderDevice) {
    let open = OPEN.with(|o| o.get());
    if open != 0 {
        let h = HWND(open as *mut _);
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            raise(h);
        }
        return;
    }
    if let Err(e) = create(dev, true) {
        log::debug(&format!("settings window failed: {e}"));
    }
}

/// Something it shows has changed elsewhere.
pub fn refresh() {
    if let Some(w) = state(HWND(OPEN.get() as *mut _)) {
        w.redraw();
    }
}

/// The settings themselves mean something else now.
pub fn reread() {
    if let Some(w) = state(HWND(OPEN.get() as *mut _)) {
        w.view.cfg = read_config();
        w.retitle();
        w.redraw();
    }
}

fn create(dev: &RenderDevice, visible: bool) -> Result<()> {
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: instance.into(),
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            // The app icon (resource 1) on the title bar and taskbar button.
            hIcon: LoadIconW(Some(instance.into()), PCWSTR(1 as _)).unwrap_or_default(),
            hIconSm: LoadImageW(Some(instance.into()), PCWSTR(1 as _), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR)
                .map(|h| HICON(h.0))
                .unwrap_or_default(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP,
            CLASS,
            &HSTRING::from(tr("PixelPerch Settings")),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            START_W as i32,
            START_H as i32,
            None,
            None,
            Some(instance.into()),
            None,
        )?;
        let scale = GetDpiForWindow(hwnd) as f32 / 96.0;
        let _ = SetWindowPos(hwnd, None, 0, 0, (START_W * scale) as i32, (START_H * scale) as i32, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE);
        glass(hwnd, false);
        let win = Win::new(hwnd, dev.clone(), scale)?;
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(Box::new(win)) as isize);
        OPEN.with(|o| o.set(hwnd.0 as isize));
        if visible {
            let _ = ShowWindow(hwnd, SW_SHOWNORMAL);
            raise(hwnd);
        }
        if let Some(w) = state(hwnd) {
            w.layout();
        }
    }
    Ok(())
}

/// Brings the window to the front. Windows may refuse focus to a process
/// the user isn't using, so it is also lifted in the z-order directly.
pub fn raise(h: HWND) {
    unsafe {
        let _ = SetWindowPos(h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetWindowPos(h, Some(HWND_NOTOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
        let _ = SetForegroundWindow(h);
    }
}

/// The title bar and its title: Windows' own, so the Mica behind the window
/// runs up through it as in Windows' Settings.
const CAPTION: u32 = 0xFFFF_FFFF;
const CAPTION_TEXT: u32 = 0xFFFF_FFFF;

/// The window's colour where Windows shows no Mica (transparency off).
const SOLID: Rgba = Rgba(0x20, 0x20, 0x20, 0xFF);
const SOLID_LIGHT: Rgba = Rgba(0xF3, 0xF3, 0xF3, 0xFF);

/// Dark or light title bar and Windows 11's Mica behind the whole window.
pub fn glass(hwnd: HWND, light: bool) {
    unsafe {
        let dark = BOOL::from(!light);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, (&dark as *const BOOL).cast(), size_of::<BOOL>() as u32);
        // Older Windows 11 builds ignore these and keep the dark title bar.
        for (attr, color) in [(DWMWA_CAPTION_COLOR, CAPTION), (DWMWA_TEXT_COLOR, CAPTION_TEXT)] {
            let _ = DwmSetWindowAttribute(hwnd, attr, (&color as *const u32).cast(), size_of::<u32>() as u32);
        }
        if !crate::winver::is_11() {
            // No Mica: the window paints its own background.
            return;
        }
        let kind = DWMSBT_MAINWINDOW;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_SYSTEMBACKDROP_TYPE, &kind as *const _ as *const std::ffi::c_void, size_of_val(&kind) as u32);
        let m = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
        let _ = DwmExtendFrameIntoClientArea(hwnd, &m);
    }
}

fn state(hwnd: HWND) -> Option<&'static mut Win> {
    let p = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *mut Win;
    // SAFETY: set from Box::into_raw in `create`, cleared in WM_NCDESTROY; only
    // this window's procedure (one UI thread) touches it.
    unsafe { p.as_mut() }
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_NCDESTROY {
        let p = unsafe { SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0) } as *mut Win;
        if !p.is_null() {
            let mut win = unsafe { Box::from_raw(p) };
            win.close_editor();
            drop(win);
        }
        OPEN.with(|o| o.set(0));
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    if msg == WM_CLOSE {
        if BUSY.with(Cell::get) {
            PENDING_DESTROY.with(|d| d.set(true));
        } else {
            let _ = unsafe { DestroyWindow(hwnd) };
        }
        return LRESULT(0);
    }
    if msg == WM_GETMINMAXINFO {
        let scale = unsafe { GetDpiForWindow(hwnd) } as f32 / 96.0;
        let info = unsafe { &mut *(lparam.0 as *mut MINMAXINFO) };
        info.ptMinTrackSize.x = (MIN_W * scale) as i32;
        info.ptMinTrackSize.y = (MIN_H * scale) as i32;
        return LRESULT(0);
    }
    if BUSY.with(Cell::get) {
        return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
    }
    let handled = match state(hwnd) {
        Some(w) => {
            BUSY.with(|b| b.set(true));
            let res = w.handle(msg, wparam, lparam);
            BUSY.with(|b| b.set(false));
            res
        }
        None => None,
    };
    if PENDING_DESTROY.with(|d| d.replace(false)) {
        let _ = unsafe { DestroyWindow(hwnd) };
        return handled.unwrap_or_default();
    }
    handled.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) })
}

impl Win {
    fn new(hwnd: HWND, dev: RenderDevice, scale: f32) -> Result<Win> {
        // What an earlier window was told is no news; a dialog still up is.
        backup::forget();
        if backup::state() == backup::State::Choosing {
            unsafe {
                SetTimer(Some(hwnd), TIMER_BACKUP, CHECK_MS, None);
            }
        }
        let c = &dev.compositor;
        let interop: ICompositorDesktopInterop = c.cast()?;
        let target = unsafe { interop.CreateDesktopWindowTarget(hwnd, false)? };
        let root = c.CreateContainerVisual()?;
        root.SetRelativeSizeAdjustment(Vector2 { x: 1.0, y: 1.0 })?;
        target.SetRoot(&root)?;
        let content = c.CreateSpriteVisual()?;
        root.Children()?.InsertAtTop(&content)?;
        let surface = dev.create_surface(1.0, 1.0)?;
        Ok(Win {
            hwnd,
            dev,
            _target: target,
            content,
            surface,
            text: TextCache::default(),
            view: View { pages: pages(), page: 0, cfg: read_config(), scroll: 0.0, query: String::new(), before_search: 0.0, nav_scroll: 0.0, editor: None, status: None, remote_busy: false, pending_section: None, drag: None, provider: 0, apps_said: None, ptr: Pointer::default(), size: (0.0, 0.0), flip: None },
            hits: Vec::new(),
            finger: None,
            tracking: false,
            scale,
            search: new_input(hwnd, SEARCH_ID)?,
            input: new_input(hwnd, EDIT_ID)?,
            remote: None,
            thumb_drag: None,
            requests: std::collections::VecDeque::new(),
            remote_id: String::new(),
            remote_recording: false,
            input_font: unsafe { CreateFontW(-(14.0 * scale).round() as i32, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI")) },
            light: false,
        })
    }

    fn handle(&mut self, msg: u32, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_SIZE => self.layout(),
            WM_COMMAND if (wparam.0 >> 16) as u32 == EN_CHANGE => {
                if lparam.0 == self.search.0 as isize {
                    unsafe { let _ = PostMessageW(Some(self.hwnd), WM_FILTER, WPARAM(0), LPARAM(0)); }
                }
            }
            WM_CTLCOLOREDIT => {
                let dc = HDC(wparam.0 as *mut _);
                unsafe { SetBkColor(dc, windows::Win32::Foundation::COLORREF(0x282828)); SetTextColor(dc, windows::Win32::Foundation::COLORREF(0xffffff)); SetDCBrushColor(dc, windows::Win32::Foundation::COLORREF(0x282828)); }
                return Some(LRESULT(unsafe { GetStockObject(DC_BRUSH) }.0 as isize));
            }
            WM_FILTER => {
                let query = input_text(self.search);
                self.view.set_query(query);
                self.redraw();
            }
            WM_INPUT_KEY => {
                if wparam.0 == 0x1b {
                    if self.view.editor.is_some() { self.close_editor(); }
                    else { self.clear_search(); }
                } else if wparam.0 == 0x0d { self.save_editor(); }
                else { self.close_editor(); unsafe { let _ = SetFocus(Some(self.search)); } }
                self.redraw();
            }
            WM_KEYDOWN | WM_SYSKEYDOWN => {
                self.on_key(wparam.0 as u16);
            }
            WM_CHAR | WM_SYSCHAR if self.view.editor.as_ref().is_some_and(|e| e.hotkey) => {}
            WM_TIMER if wparam.0 == TIMER_REMOTE => {
                self.poll_remote();
            }
            WM_DPICHANGED => {
                self.scale = (wparam.0 & 0xFFFF) as f32 / 96.0;
                let old = self.input_font;
                self.input_font = unsafe { CreateFontW(-(14.0 * self.scale).round() as i32, 0, 0, 0, 400, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI")) };
                self.place_inputs();
                unsafe { let _ = DeleteObject(HGDIOBJ(old.0)); }
                let r = unsafe { &*(lparam.0 as *const RECT) };
                unsafe {
                    let _ = SetWindowPos(self.hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
                }
                self.layout();
            }
            WM_ACTIVATE => {
                // Pick up edits made in the file or the island meanwhile.
                self.view.cfg = read_config();
                if wparam.0 & 0xffff == 0 { self.close_editor(); }
                else if self.remote.is_none() { self.fetch_remote(Request { id: "$language".into(), value: json!(self.view.cfg.general.language), ..Request::default() }); }
                self.redraw();
                return None;
            }
            WM_LBUTTONDOWN => {
                let at = self.dip(lparam);
                // A finger lost on the way never lifted: start afresh.
                self.finger = None;
                self.view.ptr = Pointer { at: Some(at), down: true };
                // A finger may be scrolling: its tap counts when it lifts.
                if touch::from_finger() && !matches!(self.hit_at(at), Some(Hit::Slider(..))) {
                    self.finger = Some((at, at.1, false));
                    unsafe {
                        SetCapture(self.hwnd);
                    }
                    self.redraw();
                } else {
                    self.on_down(at);
                }
            }
            WM_MOUSEMOVE if self.finger.is_some() => {
                let (x, y) = self.dip(lparam);
                if let Some(((sx, sy), last, moved)) = self.finger.as_mut() {
                    *moved = *moved || touch::is_drag(x - *sx, y - *sy);
                    if *moved {
                        // The page follows the finger, and nothing stays pressed.
                        self.view.scroll -= y - *last;
                        *last = y;
                        self.view.ptr = Pointer::default();
                        self.redraw();
                    }
                }
            }
            WM_LBUTTONUP if self.finger.is_some() => {
                // Taken first: letting go of the mouse sends WM_CAPTURECHANGED
                // straight away, and that clears it.
                let finger = self.finger.take();
                unsafe {
                    let _ = ReleaseCapture();
                }
                self.view.ptr = Pointer::default();
                match finger {
                    Some((at, _, false)) => self.on_down(at),
                    _ => self.redraw(),
                }
            }
            // Taken away (Alt+Tab, a dialog): no button-up follows.
            WM_CAPTURECHANGED => {
                self.finger = None;
                self.thumb_drag = None;
                if self.view.drag.is_some() {
                    self.on_drag_end();
                }
            }
            WM_MOUSEMOVE if self.thumb_drag.is_some() => {
                let y = self.dip(lparam).1;
                if let Some((start_y, start_scroll)) = self.thumb_drag {
                    let (_, total) = self.view.sections();
                    self.view.scroll = start_scroll + (y - start_y) * total / self.view.viewport_h();
                    self.redraw();
                }
            }
            WM_LBUTTONUP if self.thumb_drag.is_some() => {
                self.thumb_drag = None;
                unsafe { let _ = ReleaseCapture(); }
            }
            WM_MOUSEMOVE if self.view.drag.is_some() => self.on_drag(self.dip(lparam).0),
            WM_LBUTTONUP if self.view.drag.is_some() => self.on_drag_end(),
            WM_MOUSEMOVE => self.on_hover(self.dip(lparam), wparam.0 & MK_LBUTTON != 0),
            WM_LBUTTONUP => {
                if self.view.ptr.down {
                    self.view.ptr.down = false;
                    self.redraw();
                }
            }
            WM_MOUSELEAVE => self.on_leave(),
            WM_MOUSEWHEEL => {
                let delta = ((wparam.0 >> 16) & 0xFFFF) as i16 as f32;
                let mut point = POINT { x: (lparam.0 & 0xffff) as i16 as i32, y: ((lparam.0 >> 16) & 0xffff) as i16 as i32 };
                unsafe { let _ = ScreenToClient(self.hwnd, &mut point); }
                if let Some(editor) = &mut self.view.editor {
                    if !editor.options.is_empty() {
                        if delta < 0.0 { editor.option_scroll = (editor.option_scroll + 1).min(editor.options.len().saturating_sub(1)); }
                        else { editor.option_scroll = editor.option_scroll.saturating_sub(1); }
                    }
                } else {
                    if (point.x as f32 / self.scale) < SIDEBAR_W {
                        self.view.nav_scroll -= delta / 120.0 * WHEEL_STEP;
                    } else { self.view.scroll -= delta / 120.0 * WHEEL_STEP; }
                }
                self.redraw();
            }
            WM_TIMER if wparam.0 == TIMER_APPS => {
                if !apps::looking() {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_APPS);
                    }
                }
                self.redraw();
            }
            WM_TIMER if wparam.0 == TIMER_SLIDE => {
                let done = self.view.flip.is_none_or(|(.., at)| at.elapsed() >= Duration::from_millis(widgets::SWITCH_MS));
                if done {
                    self.view.flip = None;
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_SLIDE);
                    }
                }
                self.redraw();
            }
            WM_TIMER if wparam.0 == TIMER_CHECK => {
                if feeds::check() != Check::Checking {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_CHECK);
                    }
                }
                self.redraw();
            }
            WM_TIMER if wparam.0 == TIMER_BACKUP => {
                if backup::state() != backup::State::Choosing {
                    unsafe {
                        let _ = KillTimer(Some(self.hwnd), TIMER_BACKUP);
                    }
                }
                self.redraw();
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

    fn dip(&self, lparam: LPARAM) -> (f32, f32) {
        let x = (lparam.0 & 0xFFFF) as i16 as f32;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as f32;
        let x = x / self.scale;
        // Mirrored as the drawing is.
        (if crate::i18n::rtl() { self.view.size.0 - x } else { x }, y / self.scale)
    }

    /// The mouse moved: redraws only when it is over something else now.
    fn on_hover(&mut self, at: (f32, f32), down: bool) {
        if touch::from_finger() {
            return;
        }
        self.track_leave();
        let was = (under(&self.hits, self.view.ptr.at), self.view.ptr.down);
        self.view.ptr = Pointer { at: Some(at), down };
        if (under(&self.hits, self.view.ptr.at), down) != was {
            self.redraw();
        }
    }

    fn on_leave(&mut self) {
        self.tracking = false;
        let was = under(&self.hits, self.view.ptr.at);
        self.view.ptr = Pointer::default();
        if was.is_some() {
            self.redraw();
        }
    }

    /// Asks Windows for WM_MOUSELEAVE, once each time the mouse comes in.
    fn track_leave(&mut self) {
        if self.tracking {
            return;
        }
        let mut t = TRACKMOUSEEVENT { cbSize: size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: self.hwnd, dwHoverTime: 0 };
        self.tracking = unsafe { TrackMouseEvent(&mut t).is_ok() };
    }

    /// Matches the drawing surface to the client area and redraws.
    fn layout(&mut self) {
        let mut r = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut r);
        }
        let (pw, ph) = ((r.right - r.left).max(1) as f32, (r.bottom - r.top).max(1) as f32);
        if (pw, ph) != (self.view.size.0 * self.scale, self.view.size.1 * self.scale) || self.view.size.0 == 0.0 {
            if let Err(e) = self.resize(pw, ph) {
                log::debug(&format!("settings resize failed: {e}"));
                return;
            }
            self.view.size = (pw / self.scale, ph / self.scale);
        }
        self.place_inputs();
        self.redraw();
    }

    fn resize(&mut self, pw: f32, ph: f32) -> Result<()> {
        self.surface = self.dev.create_surface(pw, ph)?;
        let brush = self.dev.compositor.CreateSurfaceBrushWithSurface(&self.surface)?;
        brush.SetStretch(CompositionStretch::None)?;
        brush.SetHorizontalAlignmentRatio(0.0)?;
        brush.SetVerticalAlignmentRatio(0.0)?;
        self.content.SetBrush(&brush)?;
        self.content.SetSize(Vector2 { x: pw, y: ph })
    }

    /// Slides the switch for `table`.`key` over to `on`.
    fn start_slide(&mut self, table: &'static str, key: &'static str, on: bool) {
        self.view.flip = Some((table, key, on, Instant::now()));
        unsafe {
            SetTimer(Some(self.hwnd), TIMER_SLIDE, SLIDE_FRAME_MS, None);
        }
    }

    fn redraw(&mut self) {
        // A theme with dark words is a light one, and the window follows it.
        let active = self.view.cfg.active_theme();
        let accent = active.accent;
        let light = is_light_theme(active);
        if light != self.light {
            self.light = light;
            glass(self.hwnd, light);
        }
        widgets::set_light(light);
        let theme = Theme { text: ink(), subtext: faint(0x9E), accent: widgets::window_accent(accent), ..Theme::default() };
        let mut hits = Vec::new();
        let surface = self.surface.clone();
        let dwrite = self.dev.dwrite.clone();
        self.view.clamp_scroll();
        let blur = crate::render::blur_behind();
        let view = &self.view;
        let res = draw_on(&surface, &dwrite, &self.text, &theme, self.scale, |p| view.draw(p, !blur, &mut hits));
        if let Err(e) = res {
            log::debug(&format!("settings draw failed: {e}"));
        }
        // The setup's window shares the controls and is always dark.
        widgets::set_light(false);
        self.hits = hits;
    }

    /// What is under (`x`, `y`): the topmost hit.
    fn hit_at(&self, (x, y): (f32, f32)) -> Option<Hit> {
        self.hits.iter().rev().find(|(r, _)| x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h).map(|(_, h)| h.clone())
    }

    fn on_down(&mut self, (x, y): (f32, f32)) {
        let Some(hit) = self.hit_at((x, y)) else {
            return;
        };
        if self.view.editor.is_none() { unsafe { let _ = SetFocus(Some(self.hwnd)); } }
        match hit {
            Hit::Nav(i) => {
                self.view.jump(i);
                self.view.apps_said = None;
                if self.view.pages[i].rows.iter().any(|r| matches!(r.control, Control::AiAdd)) {
                    // What was installed since is found too.
                    apps::look_again();
                    unsafe {
                        SetTimer(Some(self.hwnd), TIMER_APPS, CHECK_MS, None);
                    }
                }
            }
            Hit::Toggle(t, k, on) => {
                self.start_slide(t, k, on);
                let value = on.to_string();
                match needs(t, k, on) {
                    Some(other) => self.write_all(t, &[(k, &value), (other, "true")]),
                    None => self.write(t, k, &value),
                }
            }
            Hit::Choice(t, k, v) => self.write(t, k, &toml_string(v)),
            Hit::Panel(name, on) => {
                let list = toggle_panel(&self.view.cfg.panels, name, on);
                if list.is_empty() {
                    // At least one tab stays.
                    self.redraw();
                    return;
                }
                self.start_slide("panels", name, on);
                self.write_all("", &[("panels", &toml_array(&list)), ("panels_version", &config::PANELS_VERSION.to_string())]);
            }
            Hit::Theme(name) => self.write("", "theme", &toml_string(&name)),
            Hit::Language(code) => {
                self.write("general", "language", &toml_string(code));
                self.fetch_remote(Request { id: "$language".into(), value: json!(code), ..Request::default() });
                self.place_inputs();
            },
            Hit::Unmute(app) => {
                let list: Vec<String> = self.view.cfg.notifications.muted_apps.iter().filter(|a| **a != app).cloned().collect();
                self.write("notifications", "muted_apps", &toml_array(&list));
            }
            Hit::Unskip(app) => {
                let list: Vec<String> = self.view.cfg.clipboard.skip_apps.iter().filter(|a| **a != app).cloned().collect();
                self.write("clipboard", "skip_apps", &toml_array(&list));
            }
            Hit::OpenData => shell_open(&config::data_dir().to_string_lossy()),
            Hit::OpenConfig => shell_open(&config::config_path().to_string_lossy()),
            Hit::Export | Hit::ChooseBackup => {
                if matches!(hit, Hit::Export) { backup::export() } else { backup::choose() }
                unsafe {
                    SetTimer(Some(self.hwnd), TIMER_BACKUP, CHECK_MS, None);
                }
            }
            Hit::Restore => {
                if backup::restore() {
                    crate::update::ask_restart();
                }
            }
            Hit::ForgetBackup => backup::forget(),
            Hit::Channel => shell_open(crate::update::CHANNEL),
            Hit::Project => shell_open(crate::update::PAGE),
            Hit::Support => shell_open(crate::update::SPONSOR),
            Hit::PauseUpdate => crate::update::interrupt(false),
            Hit::CheckUpdate => crate::update::check_now(),
            Hit::InstallUpdate => crate::update::ask_install(),
            Hit::Slider(page, i, track) => {
                unsafe {
                    SetCapture(self.hwnd);
                }
                self.view.drag = Some((page, i, track, 0.0));
                self.on_drag(x);
                return;
            }
            Hit::Edit(page, row) => self.open_editor(page, row),
            Hit::Remote(id, value) => self.fetch_remote(Request { id, value, ..Request::default() }),
            Hit::Retry => self.fetch_remote(Request::default()),
            Hit::ClearSearch => self.clear_search(),
            Hit::CancelEdit => self.close_editor(),
            Hit::SaveEdit => self.save_editor(),
            Hit::EditOption(value) => {
                if let Some(editor) = self.view.editor.take() {
                    if let Control::Remote(setting) = &self.view.pages[editor.page].rows[editor.row].control {
                        self.fetch_remote(Request { id: setting.id.clone(), value, ..Request::default() });
                    }
                }
                self.close_editor();
            }
            Hit::Scrollbar(track) => {
                self.thumb_drag = Some((y, self.view.scroll));
                unsafe { SetCapture(self.hwnd); }
                let _ = track;
            }
            Hit::Cal(h) => self.on_calendar(h),
            Hit::Apps(h) => self.on_apps(h),
        }
        self.redraw();
    }

    fn fetch_remote(&mut self, mut request: Request) {
        request.chinese = crate::i18n::tr("Settings") == "设置";
        if self.remote.is_some() { self.requests.push_back(request); return; }
        self.remote_recording = request.id == "$recording" && request.value.as_bool() == Some(true);
        self.remote_id = request.id.clone();
        self.remote = Some(super::remote::request(request));
        unsafe { SetTimer(Some(self.hwnd), TIMER_REMOTE, 100, None); }
    }

    fn poll_remote(&mut self) {
        if let Some(receiver) = &self.remote {
            match receiver.try_recv() {
                Ok(result) => {
                    self.remote = None;
                    match result {
                        Ok(response) => {
                            if !response.rows.is_empty() { apply_remote(&mut self.view.pages, &response); }
                            if self.view.editor.as_ref().is_some_and(|e| e.saving && e.save_id == self.remote_id) {
                                if let Some(error) = &response.error {
                                    if let Some(editor) = &mut self.view.editor { editor.error = Some(error.clone()); editor.saving = false; }
                                } else { self.close_editor(); }
                            }
                            if self.remote_id == "$recording" && response.error.is_none() {
                                if let Some(editor) = &mut self.view.editor { editor.ready = self.remote_recording; }
                            }
                            self.view.remote_busy = response.busy;
                            self.view.status = response.status;
                        }
                        Err(_) => {
                            self.view.remote_busy = false;
                            let message = tr("Companion settings unavailable. Start or update the companion, then refresh.").to_owned();
                            if let Some(editor) = &mut self.view.editor { editor.saving = false; editor.error = Some(message.clone()); if editor.hotkey { editor.ready = true; } }
                            self.view.status = Some(message);
                        }
                    }
                    if let Some(request) = self.requests.pop_front() { self.fetch_remote(request); }
                    else if self.view.editor.as_ref().is_some_and(|e| e.hotkey) { unsafe { SetTimer(Some(self.hwnd), TIMER_REMOTE, 10000, None); } }
                    else if !self.view.remote_busy { unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_REMOTE); } }
                    self.redraw();
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    self.remote = None;
                    self.view.remote_busy = false;
                    self.view.status = Some(tr("Companion settings unavailable. Start or update the companion, then refresh.").into());
                    unsafe { let _ = KillTimer(Some(self.hwnd), TIMER_REMOTE); }
                    self.redraw();
                }
                _ => {}
            }
        } else if self.view.remote_busy {
            self.fetch_remote(Request::default());
        } else if self.view.editor.as_ref().is_some_and(|e| e.hotkey) {
            self.fetch_remote(Request { id: "$recording".into(), value: json!(true), ..Request::default() });
        }
    }

    fn clear_search(&mut self) {
        unsafe { let _ = SetWindowTextW(self.search, w!("")); }
        self.view.set_query(String::new());
    }

    fn place_inputs(&self) {
        let scale = self.scale;
        let x = SIDEBAR_W + PAD + 7.0;
        let width = (self.view.content_w() - 102.0).max(40.0);
        unsafe {
            for input in [self.search, self.input] {
                SendMessageW(input, WM_SETFONT, Some(WPARAM(self.input_font.0 as usize)), Some(LPARAM(1)));
            }
            let _ = SetWindowPos(self.search, None, (x * scale) as i32, (25.0 * scale) as i32, (width * scale) as i32, (26.0 * scale) as i32, SWP_NOZORDER | SWP_NOACTIVATE);
            let _ = ShowWindow(self.search, if self.view.editor.is_none() { SW_SHOWNA } else { SW_HIDE });
            SendMessageW(self.search, EM_SETCUEBANNER, Some(WPARAM(1)), Some(LPARAM(HSTRING::from(tr("Search settings")).as_ptr() as isize)));
            if let Some(editor) = &self.view.editor {
                let rect = self.view.editor_rect();
                let _ = SetWindowPos(self.input, None, ((rect.x + 24.0) * scale) as i32, ((rect.y + 76.0) * scale) as i32, ((rect.w - 48.0) * scale) as i32, (32.0 * scale) as i32, SWP_NOZORDER | SWP_NOACTIVATE);
                let _ = ShowWindow(self.input, if !editor.hotkey && editor.options.is_empty() { SW_SHOWNA } else { SW_HIDE });
            } else { let _ = ShowWindow(self.input, SW_HIDE); }
        }
    }

    fn open_editor(&mut self, page: usize, row: usize) {
        let item = &self.view.pages[page].rows[row];
        let (value, hotkey, options) = match &item.control {
            Control::Remote(r) => (r.text(), r.kind == Kind::Hotkey, if r.kind == Kind::Choice { r.options.clone() } else { Vec::new() }),
            _ => return,
        };
        self.view.editor = Some(Editor { page, row, title: tr(item.label.as_ref()).into(), value: value.clone(), hotkey, options, error: None, option_scroll: 0, saving: false, save_id: String::new(), ready: !hotkey });
        unsafe { let _ = SetWindowTextW(self.input, &HSTRING::from(value)); }
        self.place_inputs();
        unsafe { let _ = SetFocus(Some(if hotkey { self.hwnd } else { self.input })); }
        if hotkey { self.fetch_remote(Request { id: "$recording".into(), value: json!(true), ..Request::default() }); }
    }

    fn close_editor(&mut self) {
        let recording = self.view.editor.take().is_some_and(|e| e.hotkey);
        self.place_inputs();
        if unsafe { GetForegroundWindow() } == self.hwnd { unsafe { let _ = SetFocus(Some(self.hwnd)); } }
        if recording { self.fetch_remote(Request { id: "$recording".into(), value: json!(false), ..Request::default() }); }
    }

    fn save_editor(&mut self) {
        let Some(editor) = &self.view.editor else { return };
        if editor.saving || !editor.ready { return; }
        let (page, row, hotkey) = (editor.page, editor.row, editor.hotkey);
        let value = if hotkey { editor.value.clone() } else { input_text(self.input) };
        match &self.view.pages[page].rows[row].control {
            Control::Remote(r) => {
                let id = r.id.clone();
                if let Some(editor) = &mut self.view.editor { editor.saving = true; editor.save_id = id.clone(); }
                self.fetch_remote(Request { id, value: json!(value), ..Request::default() });
                return;
            }
            _ => {}
        }
        self.close_editor();
    }

    fn on_key(&mut self, key: u16) {
        let held = |vk: u16| unsafe { GetKeyState(vk as i32) } < 0;
        if key == 0x1b { if self.view.editor.is_some() { self.close_editor(); } else { self.clear_search(); } self.redraw(); return; }
        if self.view.editor.as_ref().is_some_and(|e| e.hotkey) {
            if !self.view.editor.as_ref().unwrap().ready { return; }
            if key == 13 { self.save_editor(); }
            else {
                let mods = (held(VK_MENU.0) as u32) | ((held(VK_CONTROL.0) as u32) << 1) | ((held(VK_SHIFT.0) as u32) << 2) | (((held(VK_LWIN.0) || held(VK_RWIN.0)) as u32) << 3);
                if let Some(binding) = Hotkey::pressed(mods, key) {
                    if let Some(editor) = &mut self.view.editor { editor.value = binding.to_string(); editor.error = None; }
                }
            }
        } else if self.view.editor.is_none() {
            if held(VK_CONTROL.0) && key == b'F' as u16 { unsafe { let _ = SetFocus(Some(self.search)); } }
            else {
                match key {
                    0x21 => self.view.scroll -= self.view.viewport_h(),
                    0x22 => self.view.scroll += self.view.viewport_h(),
                    0x24 => self.view.scroll = 0.0,
                    0x23 => self.view.scroll = f32::MAX,
                    _ => {}
                }
            }
        }
        self.redraw();
    }

    fn on_apps(&mut self, h: AppsHit) {
        let cfg = &self.view.cfg;
        let add = |w: &mut Self, new: config::AiApp| match apps::apps_after_adding(&w.view.cfg, new) {
            Some(list) => {
                w.write("ai", "apps", &crate::ai::apps_toml(&list));
                w.view.apps_said = None;
            }
            None => w.view.apps_said = Some(k!("It is in the AI tab already.")),
        };
        match h {
            AppsHit::Show(id, show) => {
                if let Some(list) = apps::hidden_after(cfg, id, show) {
                    self.write("ai", "hidden", &toml_array(&list));
                }
            }
            AppsHit::Remove(i) => {
                let list: Vec<config::AiApp> = cfg.ai.apps.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, a)| a.clone()).collect();
                self.write("ai", "apps", &crate::ai::apps_toml(&list));
            }
            AppsHit::Add(new) => add(self, new),
            AppsHit::Paste => {
                // Only on a press: the clipboard is read once and not kept.
                let text = crate::shell_util::clip::read_text(self.hwnd).unwrap_or_default();
                match crate::ai::from_paste(&text) {
                    Some(new) => add(self, new),
                    None => self.view.apps_said = Some(k!("The clipboard has no link or program path.")),
                }
            }
            AppsHit::Player(id) => self.write("music", "player", &toml_string(&id)),
        }
    }

    fn on_calendar(&mut self, h: CalHit) {
        match h {
            CalHit::Provider(i) => self.view.provider = i,
            CalHit::Open(i) => shell_open(PROVIDERS[i.min(PROVIDERS.len() - 1)].page),
            CalHit::Paste => {
                // Only on a press: the clipboard is read once and not kept.
                let text = crate::shell_util::clip::read_text(self.hwnd).unwrap_or_default();
                feeds::add(&text);
                unsafe {
                    SetTimer(Some(self.hwnd), TIMER_CHECK, CHECK_MS, None);
                }
            }
            CalHit::Remove(i) => feeds::remove(i),
        }
    }

    fn on_drag(&mut self, x: f32) {
        let Some((page, i, track, _)) = self.view.drag else { return };
        let Some((_, _, min, max, step)) = self.view.slider_of(page, i) else { return };
        let v = slider_value((x - track.x) / track.w, min, max, step);
        self.view.drag = Some((page, i, track, v));
        self.redraw();
    }

    fn on_drag_end(&mut self) {
        // Taken before letting go, which runs WM_CAPTURECHANGED at once.
        let drag = self.view.drag.take();
        unsafe {
            let _ = ReleaseCapture();
        }
        // A finger leaves nothing under it to light up.
        self.view.ptr = if touch::from_finger() { Pointer::default() } else { Pointer { down: false, ..self.view.ptr } };
        let Some((page, i, _, v)) = drag else { return };
        if let Some((t, k, _, _, step)) = self.view.slider_of(page, i) {
            self.write(t, k, &slider_toml(v, step));
        }
        self.redraw();
    }

    /// Sets one key in config.toml (the island reloads it by itself).
    fn write(&mut self, table: &str, key: &str, value: &str) {
        self.write_all(table, &[(key, value)]);
    }

    /// The title bar, in the current language.
    fn retitle(&self) {
        unsafe {
            let _ = SetWindowTextW(self.hwnd, &HSTRING::from(tr("PixelPerch Settings")));
        }
    }

    fn write_all(&mut self, table: &str, keys: &[(&str, &str)]) {
        match super::edit::save_keys(table, keys) {
            Ok(c) => {
                // The words change at once; the island follows when it reads the file.
                if crate::i18n::apply(&c.general.language) {
                    self.retitle();
                }
                self.view.cfg = c;
                self.view.status = None;
            }
            Err(e) => {
                log::debug(&format!("settings: {e}"));
                self.view.status = Some(why_unsaved(&e));
            }
        }
    }
}

impl Drop for Win {
    fn drop(&mut self) {
        unsafe { let _ = DeleteObject(HGDIOBJ(self.input_font.0)); }
    }
}

impl View {
    /// The whole window; `backdrop` when Windows paints no glass behind it.
    fn draw(&self, p: &mut Painter, backdrop: bool, hits: &mut Vec<(RectF, Hit)>) {
        let (w, h) = self.size;
        if crate::i18n::rtl() {
            p.mirror(w);
        }
        if backdrop {
            p.round_rect(RectF { x: 0.0, y: 0.0, w, h }, 0.0, if widgets::is_light() { SOLID_LIGHT } else { SOLID });
        }
        self.draw_sidebar(p, h, hits);
        self.draw_page(p, RectF { x: SIDEBAR_W, y: 0.0, w: w - SIDEBAR_W, h }, hits);
        if self.editor.is_some() { self.draw_editor(p, hits); }
    }

    fn draw_sidebar(&self, p: &mut Painter, h: f32, hits: &mut Vec<(RectF, Hit)>) {
        draw_brand(p);
        let (sections, _) = self.sections();
        let clip = RectF { x: 0.0, y: NAV_TOP, w: SIDEBAR_W, h: (h - NAV_TOP - 12.0).max(0.0) };
        p.push_clip(clip);
        for (n, section) in sections.iter().enumerate() {
            let page = &self.pages[section.page];
            let r = RectF { x: NAV_X, y: NAV_TOP + n as f32 * NAV_STEP - self.nav_scroll, w: SIDEBAR_W - 2.0 * NAV_X, h: NAV_H };
            if r.y + r.h <= clip.y || r.y >= clip.y + clip.h { continue; }
            let name = if self.query.trim().is_empty() { tr(page.title).to_owned() } else { format!("{} ({})", tr(page.title), section.rows.len()) };
            nav_item(p, r, self.ptr.look(r), self.page == section.page, page.colour, page.glyph, &name);
            let visible = clipped(r, clip);
            hits.push((visible, Hit::Nav(section.page)));
        }
        p.pop_clip();
    }

    fn row_height(&self, r: &Row) -> f32 { row_height(r, self.content_w(), &self.cfg) }
    fn content_w(&self) -> f32 { (self.size.0 - SIDEBAR_W - 2.0 * PAD).clamp(1.0, CONTENT_MAX_W) }
    fn viewport_h(&self) -> f32 { (self.size.1 - TOP - FOOT).max(1.0) }

    fn set_query(&mut self, query: String) {
        if query == self.query { return; }
        let was_empty = self.query.trim().is_empty();
        let empty = query.trim().is_empty();
        if was_empty && !empty { self.before_search = self.scroll; }
        self.query = query;
        self.scroll = if empty { self.before_search } else { 0.0 };
        self.nav_scroll = 0.0;
    }

    /// A single layout drives scrolling, navigation and hit regions after filtering.
    fn sections(&self) -> (Vec<SectionLayout>, f32) {
        let mut out = Vec::new();
        let mut y = 0.0;
        for (page_index, page) in self.pages.iter().enumerate() {
            let indices = matching_rows(page, &self.query, &self.cfg);
            if indices.is_empty() { continue; }
            let start = y;
            y += SECTION_HEAD;
            let preview = indices.iter().any(|&i| matches!(page.rows[i].control, Control::Themes));
            if preview { y += PREVIEW_H + CARD_GAP; }
            let groups = cards(&page.rows);
            let mut rows = Vec::new();
            for group in groups {
                let shown: Vec<usize> = indices.iter().copied().filter(|i| group.contains(i)).collect();
                if shown.is_empty() { continue; }
                if !rows.is_empty() { y += CARD_GAP; }
                for (n, &index) in shown.iter().enumerate() {
                    let height = self.row_height(&page.rows[index]);
                    rows.push((index, y - start, height, n == 0, n + 1 == shown.len()));
                    y += height;
                }
            }
            out.push(SectionLayout { page: page_index, y: start, height: y - start, preview, rows });
            y += SECTION_GAP;
        }
        (out, y + BOTTOM_ROOM)
    }

    fn jump(&mut self, page: usize) {
        if let Some(section) = self.sections().0.iter().find(|s| s.page == page) {
            self.scroll = section.y;
            self.page = page;
        }
    }

    fn clamp_scroll(&mut self) {
        let (sections, total) = self.sections();
        if let Some(title) = self.pending_section.clone() {
            if let Some(section) = sections.iter().find(|s| self.pages[s.page].title == title) {
                self.scroll = section.y;
                self.pending_section = None;
            }
        }
        self.scroll = self.scroll.clamp(0.0, (total - self.viewport_h()).max(0.0));
        let previous_page = self.page;
        if let Some(section) = sections.iter().rev().find(|s| s.y <= self.scroll + 2.0).or(sections.first()) {
            self.page = section.page;
        }
        if previous_page != self.page {
            if let Some(index) = sections.iter().position(|s| s.page == self.page) {
                let y = index as f32 * NAV_STEP;
                let height = self.size.1 - NAV_TOP - 12.0;
                self.nav_scroll = self.nav_scroll.max(y + NAV_H - height).min(y).max(0.0);
            }
        }
        self.nav_scroll = self.nav_scroll.clamp(0.0, (sections.len() as f32 * NAV_STEP - (self.size.1 - NAV_TOP - 12.0)).max(0.0));
    }

    fn draw_page(&self, p: &mut Painter, area: RectF, hits: &mut Vec<(RectF, Hit)>) {
        let (x, w) = (area.x + PAD, self.content_w());
        let search = RectF { x, y: 20.0, w: w - 88.0, h: 36.0 };
        widgets::card(p, search);
        p.text(if self.query.is_empty() { tr("Search settings") } else { &self.query }, RectF { x: x + 12.0, w: search.w - 24.0, ..search }, &TextStyle { size: 14.0, color: faint(0xB0), ..TextStyle::default() });
        let clear = widgets::button(p, &self.ptr, x + w - 78.0, 23.0, tr("Clear"));
        hits.push((clear, Hit::ClearSearch));
        let view = RectF { x: area.x, y: TOP, w: area.w, h: self.viewport_h() };
        p.push_clip(view);
        let (sections, total) = self.sections();
        if sections.is_empty() {
            p.text(tr("No matching settings"), RectF { x, y: TOP + 30.0, w, h: 30.0 }, &TextStyle { size: 18.0, ..TextStyle::default() });
            let r = widgets::button(p, &self.ptr, x, TOP + 76.0, tr("Clear search"));
            hits.push((r, Hit::ClearSearch));
        }
        let mut content_hits = Vec::new();
        for section in sections {
            let y = TOP + section.y - self.scroll;
            if y + section.height <= TOP || y >= view.y + view.h { continue; }
            let page = &self.pages[section.page];
            draw_head_at(p, page, x, y, w);
            if section.preview { self.draw_preview(p, RectF { x, y: y + SECTION_HEAD, w, h: PREVIEW_H }); }
            for (i, offset, height, first, last) in section.rows {
                let r = RectF { x, y: y + offset, w, h: height };
                if r.y + r.h <= TOP || r.y >= view.y + view.h { continue; }
                let c = row_card(r, first, last);
                widgets::card(p, c);
                if page.rows[i].control.flips() { widgets::card_lit(p, c, self.ptr.look(r)); }
                self.draw_row(p, r, section.page, i, &page.rows[i], &mut content_hits);
            }
        }
        p.pop_clip();
        hits.extend(content_hits.into_iter().filter_map(|(r, hit)| {
            let r = clipped(r, view);
            (r.w > 0.0 && r.h > 0.0).then_some((r, hit))
        }));
        if total > view.h {
            let track = RectF { x: area.x + area.w - 10.0, y: TOP, w: 7.0, h: view.h };
            let height = (view.h * view.h / total).max(24.0).min(view.h);
            let y = TOP + self.scroll / (total - view.h) * (view.h - height);
            let thumb = RectF { y, h: height, ..track };
            p.round_rect(thumb, 3.0, faint(0x70));
            hits.push((RectF { x: track.x - 4.0, w: 14.0, ..thumb }, Hit::Scrollbar(track)));
        }
        let status = self.status.as_deref().unwrap_or_else(|| tr("Changes apply immediately"));
        p.text(status, RectF { x, y: area.h - FOOT + 4.0, w: w - 85.0, h: 24.0 }, &TextStyle { size: 12.0, color: faint(0xB0), ..TextStyle::default() });
        let retry = widgets::button(p, &self.ptr, x + w - 78.0, area.h - FOOT, tr("Refresh"));
        hits.push((retry, Hit::Retry));
    }

    /// The island as it will look: closed and open, in the current theme.
    fn draw_preview(&self, p: &mut Painter, r: RectF) {
        widgets::card(p, r);
        let theme = self.cfg.active_theme();
        let isl = &self.cfg.island;
        let fill = Rgba(theme.tint.0, theme.tint.1, theme.tint.2, theme.tint.3.max(0xC0));
        let cw = isl.collapsed_w.min(r.w / 2.0 - 40.0);
        let closed = RectF { x: r.x + r.w * 0.25 - cw / 2.0, y: r.y + r.h / 2.0 - isl.collapsed_h / 2.0, w: cw, h: isl.collapsed_h };
        p.round_rect(closed, isl.radius_collapsed.min(closed.h / 2.0), fill);
        p.circle(closed.x + closed.w - 18.0, closed.y + closed.h / 2.0, 3.5, theme.accent);
        let k = (r.h - 24.0) / isl.expanded_h;
        let open = RectF { w: isl.expanded_w * k, h: isl.expanded_h * k, x: r.x + r.w * 0.72 - isl.expanded_w * k / 2.0, y: r.y + 12.0 };
        p.round_rect(open, isl.radius_expanded * k, fill);
        let st = TextStyle { size: 11.0, align: Align::Center, ..TextStyle::default() };
        p.text(&format!("{} · {} · {}", tr("Music"), tr("Tasks"), tr("Clipboard")), RectF { y: open.y + 8.0, h: 16.0, ..open }, &TextStyle { color: theme.text, ..st });
        p.progress(RectF { x: open.x + 16.0, y: open.y + open.h - 22.0, w: open.w - 32.0, h: 4.0 }, 0.4, theme.accent);
    }

    /// How wide a row's control is, so its words stop short of it.
    fn control_w(&self, p: &Painter, row: &Row) -> f32 {
        match &row.control {
            Control::Toggle { .. } | Control::Panel(_) => {
                let st = TextStyle { size: 14.0, ..TextStyle::default() };
                let words = p.text_width(tr("On"), &st).max(p.text_width(tr("Off"), &st)).ceil();
                widgets::SWITCH_W + widgets::SWITCH_WORDS_GAP + words
            }
            Control::Choice { options, .. } => widgets::segments_width(p, &labels(options)),
            Control::Slider { .. } => SLIDER_W + VALUE_W,
            _ => 0.0,
        }
    }

    /// How far on the switch for `table`.`key` is drawn, from 0 to 1: `on`,
    /// unless it was just flipped there and is still sliding.
    fn slid(&self, table: &str, key: &str, on: bool) -> f32 {
        let settled = if on { 1.0 } else { 0.0 };
        match self.flip {
            Some((t, k, to, at)) if t == table && k == key && to == on => {
                let s = widgets::slide(at.elapsed().as_millis() as u64);
                if on { s } else { 1.0 - s }
            }
            _ => settled,
        }
    }

    fn draw_row(&self, p: &mut Painter, r: RectF, page: usize, i: usize, row: &Row, hits: &mut Vec<(RectF, Hit)>) {
        // A switch's whole card is pressed to flip it, so the whole card lights up.
        let look = if row.control.flips() { self.ptr.look(r) } else { Look::Idle };
        if !matches!(row.control, Control::Remote(_) | Control::Fixed(_)) { self.draw_label(p, r, row); }
        let cy = r.y + r.h / 2.0;
        let right = r.x + r.w - INSET;
        match &row.control {
            Control::Toggle { table, key, get } => {
                let on = get(&self.cfg);
                widgets::switch_at(p, right, cy, self.slid(table, key, on), look);
                widgets::switch_words(p, right, cy, tr(if on { "On" } else { "Off" }));
                hits.push((r, Hit::Toggle(table, key, !on)));
            }
            Control::Panel(name) => {
                let on = self.cfg.panels.iter().any(|p| p == name);
                widgets::switch_at(p, right, cy, self.slid("panels", name, on), look);
                widgets::switch_words(p, right, cy, tr(if on { "On" } else { "Off" }));
                hits.push((r, Hit::Panel(name, !on)));
            }
            Control::Choice { table, key, options, get } => {
                let names = labels(options);
                let cur = get(&self.cfg);
                let chosen = options.iter().position(|(v, _)| *v == cur);
                let x = right - widgets::segments_width(p, &names);
                let segs = widgets::segments(p, &self.ptr, x, cy, &names, chosen);
                hits.extend(segs.into_iter().zip(options.iter()).map(|(s, (v, _))| (s, Hit::Choice(table, key, v))));
            }
            Control::Slider { .. } => self.draw_slider(p, right, cy, page, i, row, hits),
            Control::Fixed(_) | Control::Remote(_) => self.draw_extended(p, r, page, i, row, hits),
            Control::Themes => self.draw_themes(p, r, hits),
            Control::Muted => {
                let hint = tr("None. Use the bell-off button on a notification to mute its app.");
                self.draw_chips(p, r, &self.cfg.notifications.muted_apps, hint, Hit::Unmute, hits);
            }
            Control::Skipped => {
                let hint = tr("None. Use the button on a clipboard item to skip its app.");
                self.draw_chips(p, r, &self.cfg.clipboard.skip_apps, hint, Hit::Unskip, hits);
            }
            Control::DataFolder => draw_data(p, &self.ptr, r, hits),
            Control::Backup => draw_backup(p, &self.ptr, r, &backup::state(), hits),
            Control::Updates => draw_updates(p, &self.ptr, r, &crate::update::status(), hits),
            Control::Language => self.draw_languages(p, r, hits),
            Control::Calendars => {
                let mut cal = Vec::new();
                calendars::draw(p, &self.ptr, r, self.provider, &mut cal);
                hits.extend(cal.into_iter().map(|(r, h)| (r, Hit::Cal(h))));
            }
            Control::AiAssistants | Control::AiAdd | Control::Player => {
                let mut got = Vec::new();
                match row.control {
                    Control::AiAssistants => apps::draw_assistants(p, &self.ptr, r, &self.cfg, &mut got),
                    Control::AiAdd => apps::draw_add(p, &self.ptr, r, &self.cfg, self.apps_said.map(tr), &mut got),
                    _ => apps::draw_player(p, &self.ptr, r, &self.cfg, &mut got),
                }
                hits.extend(got.into_iter().map(|(r, h)| (r, Hit::Apps(h))));
            }
        }
    }

    /// The row's name, and what it does under it; a block's sit at its top.
    fn draw_label(&self, p: &mut Painter, r: RectF, row: &Row) {
        let room = self.control_w(p, row);
        let w = r.w - 2.0 * INSET - if room > 0.0 { room + 16.0 } else { 0.0 };
        let has_desc = !row.desc.is_empty();
        let top = if row.control.is_block() || has_desc { r.y + 12.0 } else { r.y + (r.h - 20.0) / 2.0 };
        let label = TextStyle { size: 14.0, color: ink(), ..TextStyle::default() };
        p.text(tr(row.label.as_ref()), RectF { x: r.x + INSET, y: top, w, h: 20.0 }, &label);
        if has_desc {
            let d = TextStyle { size: 12.0, color: faint(0xA8), ..TextStyle::default() };
            p.text(tr(row.desc.as_ref()), RectF { x: r.x + INSET, y: top + 21.0, w, h: 18.0 }, &d);
        }
    }

    fn draw_slider(&self, p: &mut Painter, right: f32, cy: f32, page: usize, i: usize, row: &Row, hits: &mut Vec<(RectF, Hit)>) {
        let Control::Slider { min, max, step, unit, get, .. } = &row.control else { return };
        let dragged = matches!(self.drag, Some((dp, di, _, _)) if dp == page && di == i);
        let v = match self.drag {
            Some((dp, di, _, dv)) if dp == page && di == i => dv,
            _ => get(&self.cfg),
        };
        let track = RectF { x: right - SLIDER_W, y: cy - 10.0, w: SLIDER_W, h: 20.0 };
        let hit = RectF { x: track.x - 10.0, y: cy - 14.0, w: track.w + 20.0, h: 28.0 };
        let look = if dragged { Look::Pressed } else { self.ptr.look(hit) };
        widgets::slider(p, track, (v - min) / (max - min), look);
        let st = TextStyle { size: 12.0, color: faint(0xC8), align: Align::Right, mono: true, ..TextStyle::default() };
        p.text(&format!("{}{unit}", slider_toml(v, *step)), RectF { x: track.x - VALUE_W, y: cy - 9.0, w: VALUE_W - 16.0, h: 18.0 }, &st);
        hits.push((hit, Hit::Slider(page, i, track)));
    }

    fn draw_themes(&self, p: &mut Painter, r: RectF, hits: &mut Vec<(RectF, Hit)>) {
        let in_row = themes_in_row(r.w);
        for (i, name) in self.cfg.theme_names().into_iter().enumerate() {
            let Some(t) = self.cfg.themes.get(name) else { continue };
            let x = r.x + INSET + (i % in_row) as f32 * (SWATCH_W + SWATCH_GAP);
            let card = RectF { x, y: r.y + 60.0 + (i / in_row) as f32 * SWATCH_STEP, w: SWATCH_W, h: 62.0 };
            let look = self.ptr.look(card);
            let ring = RectF { x: card.x - 3.5, y: card.y - 3.5, w: card.w + 7.0, h: card.h + 7.0 };
            if *name == self.cfg.theme {
                p.round_rect_stroke(ring, R_CARD + 2.0, 2.0, p.theme.accent);
            } else if look != Look::Idle {
                p.round_rect_stroke(ring, R_CARD + 2.0, 1.5, lit(0x40, look));
            }
            // On a light window a see-through card would show grey.
            let fill = Rgba(t.tint.0, t.tint.1, t.tint.2, if widgets::is_light() { 0xFF } else { t.tint.3.max(0xD0) });
            p.round_rect(card, R_CARD - 1.0, fill);
            p.sheen(card, R_CARD - 1.0, WHITE, 0x14);
            p.round_rect_stroke(card, R_CARD - 1.0, 1.0, faint(0x18));
            p.round_rect(RectF { x: card.x + 14.0, y: card.y + 14.0, w: 44.0, h: 10.0 }, 5.0, Rgba(t.text.0, t.text.1, t.text.2, 0xE0));
            p.circle(card.x + card.w - 18.0, card.y + 19.0, 5.0, t.accent);
            let st = TextStyle { size: 12.0, weight: 600, color: t.text, ..TextStyle::default() };
            p.text(&theme_name(name), RectF { x: card.x + 14.0, y: card.y + 34.0, w: card.w - 20.0, h: 18.0 }, &st);
            if look == Look::Pressed {
                p.round_rect(card, R_CARD - 1.0, Rgba(0, 0, 0, 0x30));
            }
            hits.push((card, Hit::Theme(name.to_string())));
        }
    }

    /// Every language as a chip; "Same as Windows" says which one that is.
    fn draw_languages(&self, p: &mut Painter, r: RectF, hits: &mut Vec<(RectF, Hit)>) {
        let in_row = languages_in_row(r.w);
        // The chips share the card's width.
        let w = (r.w - 2.0 * INSET - (in_row - 1) as f32 * LANG_GAP) / in_row as f32;
        let chosen = chosen_language(&self.cfg.general.language);
        for (i, (code, name)) in languages().into_iter().enumerate() {
            let x = r.x + INSET + (i % in_row) as f32 * (w + LANG_GAP);
            let chip = RectF { x, y: r.y + LANG_TOP + (i / in_row) as f32 * LANG_STEP, w, h: LANG_H };
            let system = code == crate::i18n::SYSTEM;
            let sub = system.then(|| crate::i18n::windows_lang().native_name());
            widgets::chip(p, &self.ptr, chip, if system { tr(name) } else { name }, sub, code == chosen);
            hits.push((chip, Hit::Language(code)));
        }
    }

    /// A list of apps as chips, each with × to take it off; `hint` when empty.
    fn draw_chips(&self, p: &mut Painter, r: RectF, list: &[String], hint: &str, off: fn(String) -> Hit, hits: &mut Vec<(RectF, Hit)>) {
        let y = r.y + 58.0;
        if list.is_empty() {
            let st = TextStyle { size: 12.0, color: faint(0x80), ..TextStyle::default() };
            p.text(hint, RectF { x: r.x + INSET, y, w: r.w - 2.0 * INSET, h: 20.0 }, &st);
            return;
        }
        let st = TextStyle { size: 12.0, color: ink(), ..TextStyle::default() };
        let mut x = r.x + INSET;
        for app in list {
            let w = p.text_width(app, &st).ceil() + 40.0;
            let chip = RectF { x, y, w, h: 28.0 };
            p.round_rect(chip, R_CONTROL, faint(0x14));
            p.round_rect_stroke(chip, R_CONTROL, 1.0, faint(0x14));
            p.text(app, RectF { x: chip.x + 12.0, w: chip.w - 34.0, ..chip }, &st);
            let x_btn = RectF { x: chip.x + chip.w - 26.0, w: 24.0, ..chip };
            widgets::cross(p, &self.ptr, x_btn, 9.0);
            hits.push((x_btn, off(app.clone())));
            x += w + 8.0;
        }
    }

    fn draw_extended(&self, p: &mut Painter, r: RectF, page: usize, row: usize, item: &Row, hits: &mut Vec<(RectF, Hit)>) {
        let inner = RectF { x: r.x + INSET, y: r.y + 10.0, w: r.w - INSET * 2.0, h: 22.0 };
        p.text(tr(item.label.as_ref()), inner, &TextStyle { size: 14.0, weight: 600, ..TextStyle::default() });
        p.text(tr(item.desc.as_ref()), RectF { y: r.y + 34.0, h: 18.0, ..inner }, &TextStyle { size: 12.0, color: faint(0xA8), ..TextStyle::default() });
        let y = r.y + 66.0;
        match &item.control {
            Control::Fixed(keys) => {
                p.text(&format!("{} · {}", keys, tr("Fixed shortcut")), RectF { y, h: 28.0, ..inner }, &TextStyle { size: 13.0, color: faint(0xC8), ..TextStyle::default() });
            }
            Control::Remote(setting) => {
                if setting.kind == Kind::Toggle {
                    let on = setting.value.as_bool().unwrap_or(false);
                    widgets::switch_at(p, inner.x + 50.0, y + 15.0, if on { 1.0 } else { 0.0 }, self.ptr.look(r));
                    if setting.enabled { hits.push((RectF { x: inner.x, y, w: 60.0, h: 32.0 }, Hit::Remote(setting.id.clone(), json!(!on)))); }
                } else if setting.kind == Kind::Info {
                    p.text(&setting.text(), RectF { y, h: 30.0, ..inner }, &TextStyle { size: 13.0, color: faint(0xB0), ..TextStyle::default() });
                } else {
                    let text = if setting.kind == Kind::Action { tr("Open").to_owned() }
                        else if setting.kind == Kind::Choice { setting.options.iter().find(|(_, v)| *v == setting.value).map(|(label, _)| label.clone()).unwrap_or_else(|| setting.text()) }
                        else { let text = setting.text(); if text.is_empty() { tr("Edit").to_owned() } else { text.chars().take(if setting.kind == Kind::Hotkey { 22 } else { 32 }).collect() } };
                    let button = widgets::button(p, &self.ptr, inner.x, y, &text);
                    if setting.enabled {
                        hits.push((button, if setting.kind == Kind::Action { Hit::Remote(setting.id.clone(), Value::Null) } else { Hit::Edit(page, row) }));
                    }
                    if setting.kind == Kind::Hotkey {
                        let off = widgets::button(p, &self.ptr, button.x + button.w + 10.0, y, tr("Off"));
                        if setting.enabled { hits.push((off, Hit::Remote(setting.id.clone(), json!("off")))); }
                        if let Some(default) = &setting.default {
                            let reset = widgets::button(p, &self.ptr, off.x + off.w + 10.0, y, tr("Restore default"));
                            if setting.enabled { hits.push((reset, Hit::Remote(setting.id.clone(), default.clone()))); }
                        }
                    }
                }
                if !setting.enabled { p.text(tr("Unavailable"), RectF { y, h: 30.0, x: inner.x + 170.0, w: inner.w - 170.0 }, &TextStyle { size: 12.0, color: faint(0x80), ..TextStyle::default() }); }
            }
            _ => {}
        }
    }

    fn editor_rect(&self) -> RectF {
        let count = self.editor.as_ref().map_or(0, |e| e.options.len());
        let height = if count > 0 { 108.0 + count as f32 * 38.0 } else { 235.0 };
        RectF { x: SIDEBAR_W + 20.0, y: 100.0, w: (self.size.0 - SIDEBAR_W - 40.0).max(300.0), h: height.min(self.size.1 - 120.0) }
    }

    fn draw_editor(&self, p: &mut Painter, hits: &mut Vec<(RectF, Hit)>) {
        let Some(editor) = &self.editor else { return };
        hits.clear();
        p.round_rect(RectF { x: 0.0, y: 0.0, w: self.size.0, h: self.size.1 }, 0.0, Rgba(0, 0, 0, 180));
        let r = self.editor_rect();
        p.round_rect(r, R_CARD, SOLID);
        p.round_rect_stroke(r, R_CARD, 1.0, faint(0x40));
        let inner = RectF { x: r.x + 24.0, y: r.y + 20.0, w: r.w - 48.0, h: 30.0 };
        p.text(&editor.title, inner, &TextStyle { size: 19.0, weight: 600, ..TextStyle::default() });
        if editor.hotkey {
            p.text(&editor.value, RectF { y: r.y + 72.0, h: 32.0, ..inner }, &TextStyle { size: 20.0, ..TextStyle::default() });
            p.text(if editor.ready { tr("Press a shortcut, then save. Esc cancels.") } else { tr("Working on it…") }, RectF { y: r.y + 114.0, h: 24.0, ..inner }, &TextStyle { size: 12.0, color: faint(0xB0), ..TextStyle::default() });
        }
        if editor.options.is_empty() {
            if let Some(error) = &editor.error {
                p.text(error, RectF { y: r.y + 145.0, h: 26.0, ..inner }, &TextStyle { size: 12.0, color: Rgba(255, 160, 140, 255), ..TextStyle::default() });
            }
            let save = widgets::button(p, &self.ptr, inner.x, r.y + r.h - 48.0, tr("Save"));
            if editor.ready && !editor.saving { hits.push((save, Hit::SaveEdit)); }
        } else {
            for (i, (label, value)) in editor.options.iter().skip(editor.option_scroll).enumerate() {
                let y = r.y + 62.0 + i as f32 * 38.0;
                if y + 32.0 > r.y + r.h - 42.0 { break; }
                let button = widgets::button(p, &self.ptr, inner.x, y, label);
                hits.push((button, Hit::EditOption(value.clone())));
            }
        }
        let cancel = widgets::button(p, &self.ptr, r.x + r.w - 110.0, r.y + r.h - 48.0, tr("Cancel"));
        hits.push((cancel, Hit::CancelEdit));
    }

    fn slider_of(&self, page: usize, i: usize) -> Option<(&'static str, &'static str, f32, f32, f32)> {
        match self.pages.get(page)?.rows.get(i)?.control {
            Control::Slider { table, key, min, max, step, .. } => Some((table, key, min, max, step)),
            _ => None,
        }
    }
}

/// A tiny island as the logo, the app's name and "Settings".
/// Where the Support link sits: at the sidebar's foot, when that is
/// clear of the pages above it; otherwise only the About card has it.
fn support_spot(h: f32, pages: usize) -> Option<RectF> {
    let y = h - SUPPORT_FOOT - NAV_H;
    let below_pages = NAV_TOP + pages as f32 * NAV_STEP;
    (y >= below_pages).then_some(RectF { x: NAV_X, y, w: SIDEBAR_W - 2.0 * NAV_X, h: NAV_H })
}

/// A sidebar line, as Windows' navigation draws it: lit under the pointer;
/// when chosen, on a lighter layer with a short accent bar at its start.
fn nav_item(p: &mut Painter, r: RectF, look: Look, on: bool, colour: Rgba, glyph: char, name: &str) {
    let fill = match (on, look) {
        (true, Look::Pressed) | (false, Look::Hover) => 0x0A,
        (true, _) => 0x0F,
        (false, Look::Pressed) => 0x06,
        (false, Look::Idle) => 0x00,
    };
    if fill > 0 {
        p.round_rect(r, R_CONTROL, faint(fill));
    }
    if on {
        let bar = RectF { x: r.x, y: r.y + (r.h - NAV_BAR_H) / 2.0, w: NAV_BAR_W, h: NAV_BAR_H };
        p.round_rect(bar, NAV_BAR_W / 2.0, p.theme.accent);
    }
    p.icon(glyph, RectF { x: r.x + 14.0, w: NAV_ICON, ..r }, NAV_ICON, colour);
    let st = TextStyle { size: 14.0, color: ink(), ..TextStyle::default() };
    p.text(name, RectF { x: r.x + 44.0, w: r.w - 50.0, ..r }, &st);
}

/// The app's name over "Settings", beside its little notch.
fn draw_brand(p: &mut Painter) {
    let accent = p.theme.accent;
    p.round_rect(RectF { x: 20.0, y: 32.0, w: 26.0, h: 10.0 }, 5.0, Rgba(0, 0, 0, 0xFF));
    p.circle(41.0, 37.0, 2.0, accent);
    let title = TextStyle { size: 14.0, weight: 600, color: ink(), ..TextStyle::default() };
    p.text("PixelPerch", RectF { x: 56.0, y: 22.0, w: 160.0, h: 20.0 }, &title);
    let sub = TextStyle { size: 12.0, color: faint(0xA8), ..TextStyle::default() };
    p.text(tr("Settings"), RectF { x: 56.0, y: 41.0, w: 160.0, h: 16.0 }, &sub);
}

/// The page's title, large as Windows' Settings has it, with its one line under it.
fn why_unsaved(e: &SaveError) -> String {
    match e {
        SaveError::Disk(_) => trf("Not saved. PixelPerch can't write to its folder: {}", &[&config::data_dir().display()]),
        SaveError::Refused(_) => tr("Not saved. There is a mistake in config.toml.").into(),
    }
}

fn draw_head_at(p: &mut Painter, page: &Page, x: f32, y: f32, w: f32) {
    let title = TextStyle { size: 28.0, weight: 600, color: ink(), ..TextStyle::default() };
    p.text(tr(page.title), RectF { x, y: y + 2.0, w, h: 38.0 }, &title);
    let sub = TextStyle { size: 13.0, color: faint(0xA8), ..TextStyle::default() };
    p.text(tr(page.subtitle), RectF { x, y: y + 43.0, w, h: 20.0 }, &sub);
}

/// Between two settings' cards in a group.
const ROW_GAP: f32 = 4.0;

/// A row's card: its rect, a little in from the next row on each side it has one.
fn row_card(r: RectF, first: bool, last: bool) -> RectF {
    let top = if first { 0.0 } else { ROW_GAP / 2.0 };
    let bottom = if last { 0.0 } else { ROW_GAP / 2.0 };
    RectF { y: r.y + top, h: r.h - top - bottom, ..r }
}

/// A row: without a description, and with one.
const ROW_H: f32 = 50.0;
const ROW_DESC_H: f32 = 64.0;

/// A slider's track, and the room for its value to its left.
const SLIDER_W: f32 = 220.0;
const VALUE_W: f32 = 80.0;

/// Theme cards.
const SWATCH_W: f32 = 104.0;
const SWATCH_GAP: f32 = 14.0;
const SWATCH_STEP: f32 = 76.0;

/// Language chips: from the row's top to the first, their least width and
/// their height, and the step from one line of them to the next.
const LANG_TOP: f32 = 60.0;
const LANG_W: f32 = 130.0;
const LANG_H: f32 = 42.0;
const LANG_GAP: f32 = 10.0;
const LANG_STEP: f32 = LANG_H + LANG_GAP;

fn languages_in_row(w: f32) -> usize {
    ((w - 2.0 * INSET + LANG_GAP) / (LANG_W + LANG_GAP)).max(1.0) as usize
}

/// The language row's height in a card this wide.
fn language_height(w: f32) -> f32 {
    LANG_TOP + languages().len().div_ceil(languages_in_row(w)) as f32 * LANG_STEP - LANG_GAP + 20.0
}

/// How many fit side by side in a row this wide.
fn themes_in_row(w: f32) -> usize {
    ((w - 2.0 * INSET + SWATCH_GAP) / (SWATCH_W + SWATCH_GAP)).max(1.0) as usize
}

fn row_height(r: &Row, w: f32, cfg: &Config) -> f32 {
    match r.control {
        Control::Remote(_) | Control::Fixed(_) => 112.0,
        Control::Themes => 66.0 + cfg.themes.len().div_ceil(themes_in_row(w)) as f32 * SWATCH_STEP,
        Control::AiAssistants => apps::assistants_height(cfg, w),
        Control::AiAdd => apps::add_height(cfg, w),
        Control::Player => apps::player_height(cfg, w),
        Control::Muted | Control::Skipped => 100.0,
        Control::DataFolder => 150.0,
        Control::Backup => if backup_words(&backup::state()).is_some() { 134.0 } else { 108.0 },
        Control::Updates => {
            let rows = button_rows(&update_buttons(&crate::update::status()).map(|(label, _)| label), w - 2.0 * INSET).last().map_or(0, |last| *last);
            112.0 + rows as f32 * BUTTON_ROW
        }
        Control::Calendars => calendars::height(feeds::feeds().len()),
        Control::Language => language_height(w),
        _ if r.desc.is_empty() => ROW_H,
        _ => ROW_DESC_H,
    }
}

/// The words of a choice's options, in the current language.
fn labels(options: &[(&'static str, &'static str)]) -> Vec<&'static str> {
    options.iter().map(|(_, l)| tr(l)).collect()
}

/// With Windows' transparency off there is no acrylic: paint a deep
/// background with soft colour glows so the frosted cards still read as glass.
pub fn aurora(p: &mut Painter, w: f32, h: f32) {
    p.round_rect(RectF { x: 0.0, y: 0.0, w, h }, 0.0, Rgba(0x0E, 0x0E, 0x14, 0xFF));
    let a = p.theme.accent;
    for (cx, cy, r, c) in [
        (w * 0.85, h * 0.10, h * 0.70, Rgba(a.0, a.1, a.2, 0x40)),
        (w * 0.30, h * 1.00, h * 0.80, Rgba(0x8A, 0x3F, 0xFC, 0x55)),
        (w * 0.02, h * 0.15, h * 0.45, Rgba(0xFF, 0x3D, 0x9A, 0x38)),
    ] {
        p.glow(cx, cy, r, c);
    }
}

fn draw_data(p: &mut Painter, ptr: &Pointer, r: RectF, hits: &mut Vec<(RectF, Hit)>) {
    let mono = TextStyle { size: 12.0, color: faint(0xD8), mono: true, ..TextStyle::default() };
    let dir = config::data_dir();
    p.text(&dir.to_string_lossy(), RectF { x: r.x + INSET, y: r.y + 58.0, w: r.w - 2.0 * INSET, h: 18.0 }, &mono);
    draw_buttons(p, ptr, r.x + INSET, r.y + 86.0, [(tr("Open data folder"), Hit::OpenData), (tr("Open config file"), Hit::OpenConfig)], hits);
    let ident = if crate::notifications::listener::has_package_identity() { tr("Notifications: set up") } else { tr("Notifications: not set up yet: see the Notifications tab") };
    let st = TextStyle { size: 11.5, color: faint(0x88), ..TextStyle::default() };
    p.text(ident, RectF { x: r.x + INSET, y: r.y + 124.0, w: r.w - 2.0 * INSET, h: 18.0 }, &st);
}

fn draw_buttons<const N: usize>(p: &mut Painter, ptr: &Pointer, mut x: f32, y: f32, all: [(&str, Hit); N], hits: &mut Vec<(RectF, Hit)>) {
    for (label, hit) in all {
        let b = widgets::button(p, ptr, x, y, label);
        hits.push((b, hit));
        x += b.w + 10.0;
    }
}

pub(super) fn backup_words(s: &backup::State) -> Option<&'static str> {
    use backup::State;
    match s {
        State::Idle | State::Choosing => None,
        State::Saved => Some(tr("Saved. Anyone who has the file can read the notes in it.")),
        State::Ready => Some(tr("This replaces your settings, notes, tasks and reminders.")),
        State::Trouble(t) => Some(tr(t)),
    }
}

fn draw_backup(p: &mut Painter, ptr: &Pointer, r: RectF, s: &backup::State, hits: &mut Vec<(RectF, Hit)>) {
    let buttons = match s {
        backup::State::Ready => [(tr("Restore and restart"), Hit::Restore), (tr("Cancel"), Hit::ForgetBackup)],
        _ => [(tr("Export"), Hit::Export), (tr("Restore"), Hit::ChooseBackup)],
    };
    draw_buttons(p, ptr, r.x + INSET, r.y + 62.0, buttons, hits);
    if let Some(words) = backup_words(s) {
        let st = TextStyle { size: 12.0, color: faint(0xD8), ..TextStyle::default() };
        p.text(words, RectF { x: r.x + INSET, y: r.y + 104.0, w: r.w - 2.0 * INSET, h: 18.0 }, &st);
    }
}

/// Where things stand (if there is anything to say), and what the button is for.
pub(super) fn update_words(s: &Status) -> (Option<String>, &'static str, Hit) {
    let check = |words: &str| ((!words.is_empty()).then(|| words.to_string()), tr("Check for updates"), Hit::CheckUpdate);
    match s {
        Status::Unknown if crate::store::STORE => check(tr("Updates come from the Microsoft Store")),
        Status::Unknown => check(""),
        Status::Looking => check(tr("Looking…")),
        Status::Latest => check(tr("This is the newest")),
        Status::Downloading { version, bytes, total,speed } => {
            let percent=100*bytes/total;
            let mut words=format!("{} {} · {:.1} / {:.1} MB · {}%",tr("Downloading"),version,*bytes as f64/1e6,*total as f64/1e6,percent);
            if *speed>0 {words.push_str(&format!(" · {:.0} KB/s · ETA {} s",*speed as f64/1000.,(total-bytes).div_ceil(*speed)));}
            (Some(words),tr("Pause"),Hit::PauseUpdate)
        }
        Status::Retrying(n,error,bytes,seconds) => (Some(format!("{} {n}/3 · {seconds} s · {:.1} MB · {error}",tr("Retrying…"),*bytes as f64/1e6)),tr("Pause"),Hit::PauseUpdate),
        Status::Paused(bytes) => (Some(format!("{} · {:.1} MB",tr("Paused"),*bytes as f64/1e6)),tr("Resume"),Hit::CheckUpdate),
        Status::Failed(error,bytes) => (Some(format!("{} · {:.1} MB · {error}",tr("Update failed"),*bytes as f64/1e6)),tr("Retry"),Hit::CheckUpdate),
        Status::Verifying => check(tr("Verifying update…")),
        Status::Trouble => (Some(tr("Update failed").into()), tr("Retry"), Hit::CheckUpdate),
        Status::Ready(o) => (Some(trf("{} is ready", &[&o.version])), tr("Install and restart"), Hit::InstallUpdate),
    }
}

fn draw_updates(p: &mut Painter, ptr: &Pointer, r: RectF, status: &Status, hits: &mut Vec<(RectF, Hit)>) {
    let (words, ..) = update_words(status);
    let st = TextStyle { size: 12.0, color: faint(0xD8), ..TextStyle::default() };
    let version = trf("Version {}", &[&crate::update::VERSION]);
    let line = match words {
        Some(w) => format!("{version} · {w}"),
        None => version,
    };
    p.text(&line, RectF { x: r.x + INSET, y: r.y + 40.0, w: r.w - 2.0 * INSET, h: 18.0 }, &st);
    let all = update_buttons(status);
    let rows = button_rows(&all.each_ref().map(|(label, _)| *label), r.w - 2.0 * INSET);
    let mut x = r.x + INSET;
    for (i, (label, hit)) in all.into_iter().enumerate() {
        if i > 0 && rows[i] != rows[i - 1] {
            x = r.x + INSET;
        }
        let b = widgets::button(p, ptr, x, r.y + 68.0 + rows[i] as f32 * BUTTON_ROW, label);
        if i != 0 || !matches!(status, Status::Verifying | Status::Looking) { hits.push((b, hit)); }
        x += b.w + BUTTON_GAP;
    }
}

const BUTTON_GAP: f32 = 10.0;
/// From one line of buttons to the next.
const BUTTON_ROW: f32 = 40.0;

/// The buttons under the version.
fn update_buttons(status: &Status) -> [(&'static str, Hit); 4] {
    let (_, label, hit) = update_words(status);
    [(label, hit), (tr("Project page"), Hit::Project), ("YouTube", Hit::Channel), (tr("Support PixelPerch"), Hit::Support)]
}

/// Which line each button goes on in a card `w` wide. The widths are
/// estimates on the large side, so none reaches past the card.
fn button_rows(labels: &[&str], w: f32) -> Vec<usize> {
    let width = |s: &str| 40.0 + s.chars().map(|c| if c as u32 >= 0x2E80 { 13.5 } else { 7.5 }).sum::<f32>();
    let (mut x, mut row) = (0.0, 0);
    labels
        .iter()
        .map(|s| {
            let b = width(s);
            if x > 0.0 && x + b > w {
                (x, row) = (0.0, row + 1);
            }
            x += b + BUTTON_GAP;
            row
        })
        .collect()
}

/// What a theme card says: the built-in ones in the current language,
/// one of the user's own as it is named.
fn theme_name(name: &str) -> String {
    let builtin = match name {
        config::WALLPAPER_THEME => k!("Wallpaper"),
        "glass" => k!("Glass"),
        "mono" => k!("Mono"),
        "black" => k!("Black"),
        "graphite" => k!("Graphite"),
        "light" => k!("Light"),
        "ocean" => k!("Ocean"),
        "forest" => k!("Forest"),
        "sunset" => k!("Sunset"),
        "rose" => k!("Rose"),
        "violet" => k!("Violet"),
        _ => return capitalise(name),
    };
    tr(builtin).to_string()
}

fn capitalise(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_uppercase().chain(c).collect()).unwrap_or_default()
}

fn is_light_theme(t: &Theme) -> bool {
    let Rgba(r, g, b, _) = t.text;
    u32::from(r) * 3 + u32::from(g) * 6 + u32::from(b) < 1280
}

fn read_config() -> Config {
    let text = std::fs::read_to_string(config::config_path()).unwrap_or_default();
    config::parse(&text).unwrap_or_default()
}

fn shell_open(path: &str) {
    unsafe {
        ShellExecuteW(None, w!("open"), &HSTRING::from(path), None, None, SW_SHOWNORMAL);
    }
}

/// Where each row starts below the top of the page's content, and how tall
/// it all is: the rows of a card touch, and cards stand `CARD_GAP` apart.
fn stack(heights: &[f32], cards: &[Range<usize>]) -> (Vec<f32>, f32) {
    let mut ys = vec![0.0; heights.len()];
    let mut y = 0.0;
    for (k, card) in cards.iter().enumerate() {
        if k > 0 {
            y += CARD_GAP;
        }
        for i in card.clone() {
            ys[i] = y;
            y += heights[i];
        }
    }
    (ys, y)
}

/// The place of the topmost thing under the pointer, if any.
fn under(hits: &[(RectF, Hit)], at: Option<(f32, f32)>) -> Option<RectF> {
    let (x, y) = at?;
    hits.iter().rev().map(|(r, _)| *r).find(|r| x >= r.x && x <= r.x + r.w && y >= r.y && y <= r.y + r.h)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The window at its first size, less the title bar.
    const W: f32 = START_W;
    const H: f32 = START_H - 32.0;

    #[test]
    fn native_search_input_filters_unicode_without_showing_a_window() {
        let _queue = crate::ui_thread().unwrap();
        let device = RenderDevice::new().unwrap();
        create(&device, false).unwrap();
        let hwnd = HWND(OPEN.get() as *mut _);
        let search = state(hwnd).unwrap().search;
        unsafe {
            SetWindowTextW(search, &HSTRING::from("热键")).unwrap();
            SendMessageW(hwnd, WM_FILTER, None, None);
        }
        let win = state(hwnd).unwrap();
        assert_eq!(win.view.query, "热键");
        let sections = win.view.sections().0;
        assert_eq!(sections.len(), 1);
        assert_eq!(win.view.pages[sections[0].page].title, "Keyboard shortcuts");
        win.clear_search();
        assert_eq!(input_text(search), "");
        assert!(win.view.sections().0.len() > 1);
        unsafe { DestroyWindow(hwnd).unwrap(); }
        assert_eq!(OPEN.get(), 0);
    }

    #[test]
    fn searching_filters_the_document_and_clearing_restores_the_position() {
        let mut v = view("Taskbar", Pointer::default());
        let before = v.scroll;
        v.set_query("opacity".into());
        let (sections, _) = v.sections();
        assert_eq!(sections.len(), 1);
        assert_eq!(v.pages[sections[0].page].title, "Appearance");
        assert_eq!(sections[0].rows.len(), 1);
        v.set_query("no such setting 93847".into());
        assert!(v.sections().0.is_empty());
        v.set_query(String::new());
        assert_eq!(v.scroll, before);
    }

    #[test]
    fn category_search_keeps_all_its_controls_and_slider_identity() {
        let mut v = view("General", Pointer::default());
        let page = v.pages.iter().position(|p| p.title == "Taskbar").unwrap();
        let row = v.pages[page].rows.iter().position(|r| matches!(r.control, Control::Slider { key: "height", .. })).unwrap();
        v.set_query("Taskbar".into());
        let layout = v.sections().0.into_iter().find(|s| s.page == page).unwrap();
        assert_eq!(layout.rows.len(), v.pages[page].rows.len());
        assert_eq!(v.slider_of(page, row).unwrap().1, "height");
        v.set_query("opacity".into());
        assert_eq!(v.slider_of(page, row).unwrap().1, "height");
    }

    #[test]
    fn scrolling_tracks_categories_and_clips_controls_below_the_header() {
        let mut v = view("General", Pointer::default());
        let section = v.sections().0.into_iter().find(|s| v.pages[s.page].title == "Appearance").unwrap();
        v.scroll = section.y + 8.0;
        v.clamp_scroll();
        assert_eq!(v.pages[v.page].title, "Appearance");
        let hits = drawn("settings-scroll-clipped", &v);
        for (r, hit) in hits {
            if matches!(hit, Hit::Slider(..) | Hit::Toggle(..) | Hit::Choice(..) | Hit::Theme(..)) {
                assert!(r.y >= TOP && r.y + r.h <= H - FOOT, "{hit:?}: {r:?}");
            }
        }
    }

    #[test]
    #[ignore = "pictures to look at"]
    fn picture_settings_unified() {
        let mut v = view("Keyboard shortcuts", Pointer::default());
        let response = Response { rows: vec![super::super::protocol::Setting {
            id: "hotkey.launcher".into(), section: "Keyboard shortcuts".into(), title: "Launcher".into(),
            description: "Global".into(), keywords: "启动器 快捷键".into(), kind: Kind::Hotkey,
            value: json!("Ctrl+Alt+Shift+F12"), options: vec![], default: Some(json!("Alt+Space")), enabled: true,
        }], ..Response::default() };
        apply_remote(&mut v.pages, &response);
        v.set_query("shortcut".into());
        v.clamp_scroll();
        drawn("settings-shortcuts", &v);
        v.set_query("Ctrl+Alt+Shift+F12".into());
        v.clamp_scroll();
        drawn("settings-search-binding", &v);
        v.size = (MIN_W, MIN_H - 32.0);
        let mut hits = Vec::new();
        crate::ui::painter::shot::take("settings-search-narrow", MIN_W as u32, (MIN_H - 32.0) as u32, |p| v.draw(p, true, &mut hits));
    }

    fn view(title: &str, ptr: Pointer) -> View {
        let pages = pages();
        let page = pages.iter().position(|p| p.title == title).expect("page");
        let mut v = View { pages, page, cfg: Config::default(), scroll: 0.0, query: String::new(), before_search: 0.0, nav_scroll: 0.0, editor: None, status: None, remote_busy: false, pending_section: None, drag: None, provider: 0, apps_said: None, ptr, size: (W, H), flip: None };
        v.jump(page);
        v.clamp_scroll();
        v
    }

    fn drawn(name: &str, v: &View) -> Vec<(RectF, Hit)> {
        let mut hits = Vec::new();
        crate::ui::painter::shot::take(name, W as u32, H as u32, |p| v.draw(p, true, &mut hits));
        hits
    }

    #[test]
    fn support_sits_at_the_sidebar_foot_only_when_it_fits_under_the_pages() {
        let n = pages().len();
        let r = support_spot(800.0, n).expect("room in a tall window");
        assert!(r.y >= NAV_TOP + n as f32 * NAV_STEP, "under the last page");
        assert!(r.y + r.h <= 800.0, "inside the window");
        assert_eq!(support_spot(NAV_TOP + n as f32 * NAV_STEP, n), None, "no room, no link");
    }

    #[test]
    fn every_page_draws_inside_the_window() {
        for page in pages() {
            let hits = drawn("settings-any", &view(page.title, Pointer::default()));
            assert!(hits.iter().any(|(_, h)| !matches!(h, Hit::Nav(_))), "{}", page.title);
            for (r, h) in &hits {
                assert!(r.x >= 0.0 && r.x + r.w <= W && r.y + r.h > 0.0, "{}: {h:?} at {r:?}", page.title);
            }
        }
    }

    #[test]
    fn a_change_that_was_not_saved_says_why() {
        assert!(why_unsaved(&SaveError::Disk("denied".into())).contains("folder"));
        assert!(why_unsaved(&SaveError::Refused("bad".into())).contains("config.toml"));
        let mut v = view("General", Pointer::default());
        v.status = Some("Not saved. PixelPerch can't write to its folder: C:\\Program Files\\PixelPerch\\data".into());
        crate::ui::painter::shot::take("settings-unsaved", 900, 300, |p| v.draw(p, true, &mut Vec::new()));
    }

    #[test]
    fn a_flipped_switch_slides_from_its_old_side() {
        let mut v = view("General", Pointer::default());
        v.flip = Some(("general", "start_with_windows", true, Instant::now()));
        assert!(v.slid("general", "start_with_windows", true) < 0.2, "just flipped: still near off");
        assert_eq!(v.slid("general", "other", true), 1.0, "other switches stay put");
        assert_eq!(v.slid("general", "start_with_windows", false), 0.0, "the change did not take: no slide");
        v.flip = Some(("general", "start_with_windows", false, Instant::now() - Duration::from_secs(1)));
        assert_eq!(v.slid("general", "start_with_windows", false), 0.0, "settled off");
    }

    #[test]
    fn a_switch_flips_from_anywhere_on_its_row() {
        let hits = drawn("settings-general", &view("General", Pointer::default()));
        let (r, _) = hits.iter().find(|(_, h)| matches!(h, Hit::Toggle("general", "start_with_windows", _))).expect("switch row");
        assert!(r.w > W - SIDEBAR_W - 2.0 * PAD - 1.0 && r.h >= ROW_H, "{r:?}");
    }

    /// Run with NP_SHOTS set to look at them.
    /// Long and non-Latin text in the Settings window. Run alone with NP_SHOTS
    /// set: it changes the app's language while it draws.
    #[test]
    #[ignore]
    fn picture_settings_languages() {
        use crate::i18n::{Lang, set};
        for (lang, name) in [(Lang::Ja, "ja"), (Lang::Hi, "hi"), (Lang::De, "de"), (Lang::Ru, "ru"), (Lang::ZhCn, "zh"), (Lang::Ko, "ko"), (Lang::Es, "es"), (Lang::He, "he")] {
            set(lang);
            drawn(&format!("settings-taskbar-{name}"), &view("Taskbar", Pointer::default()));
        }
        set(Lang::En);
    }

    /// Run alone with NP_SHOTS set: it changes the app's language.
    #[test]
    #[ignore = "pictures to look at"]
    fn picture_settings_hebrew() {
        use crate::i18n::{Lang, set};
        set(Lang::He);
        for (theme, light) in [("dark", false), ("light", true)] {
            widgets::set_light(light);
            for (title, name) in [("Appearance", "appearance"), ("General", "general")] {
                let mut v = view(title, Pointer::default());
                if light {
                    v.cfg = config::parse("theme = \"light\"").expect("config");
                }
                let mut hits = Vec::new();
                let accent = widgets::window_accent(v.cfg.active_theme().accent);
                crate::ui::painter::shot::take(&format!("settings-he-{theme}-{name}"), W as u32, H as u32, |p| {
                    let t = Theme { text: ink(), subtext: faint(0x9E), accent, ..Theme::default() };
                    let t: &'static Theme = Box::leak(Box::new(t));
                    p.theme = t;
                    v.draw(p, true, &mut hits);
                });
            }
        }
        widgets::set_light(false);
        set(Lang::En);
    }

    #[test]
    #[ignore = "pictures to look at"]
    fn picture_settings_about() {
        drawn("settings-about", &view("Data & about", Pointer::default()));
        backup::pretend_chosen(&std::env::temp_dir().join("no-such-folder"));
        crate::i18n::set(crate::i18n::Lang::De);
        let mut narrow = view("Data & about", Pointer::default());
        narrow.size = (MIN_W, MIN_H - 32.0);
        crate::ui::painter::shot::take("settings-backup-narrow", MIN_W as u32, (MIN_H - 32.0) as u32, |p| narrow.draw(p, true, &mut Vec::new()));
        crate::i18n::set(crate::i18n::Lang::En);
        backup::forget();
    }

    #[test]
    #[ignore = "pictures to look at"]
    fn picture_settings_ai() {
        let mut v = view("AI", Pointer::default());
        v.cfg.ai.hidden = vec!["poe".into(), "kimi".into()];
        v.cfg.ai.apps = vec![
            config::AiApp { name: "Claude".into(), target: r"shell:AppsFolder\Claude_pzs8sxrjxfjjc!Claude".into() },
            config::AiApp { name: "Phind".into(), target: "https://www.phind.com/".into() },
        ];
        v.apps_said = Some("The clipboard has no link or program path.");
        drawn("settings-ai", &v);
        v.scroll = f32::MAX;
        v.clamp_scroll();
        drawn("settings-ai-end", &v);
        let mut m = view("Music", Pointer::default());
        m.cfg.music.player = "Spotify.exe".into();
        drawn("settings-music", &m);
    }

    #[test]
    #[ignore = "pictures to look at"]
    fn picture_settings() {
        let at = |x: f32, y: f32| Pointer { at: Some((x, y)), down: false };
        drawn("settings-general", &view("General", at(600.0, 140.0)));
        let mut language = view("General", at(560.0, 560.0));
        language.scroll = f32::MAX;
        language.clamp_scroll();
        drawn("settings-language", &language);
        drawn("settings-appearance", &view("Appearance", at(120.0, 98.0)));
        drawn("settings-taskbar", &view("Taskbar", Pointer { at: Some((697.0, 282.0)), down: true }));
        drawn("settings-tabs", &view("Tabs", at(780.0, 190.0)));
        drawn("settings-data", &view("Data & about", at(330.0, 205.0)));
        drawn("settings-calendar", &view("Calendar", Pointer::default()));
        let mut narrow = view("Taskbar", at(330.0, 210.0));
        narrow.size = (MIN_W, MIN_H - 32.0);
        let mut hits = Vec::new();
        crate::ui::painter::shot::take("settings-narrow", MIN_W as u32, (MIN_H - 32.0) as u32, |p| narrow.draw(p, true, &mut hits));
    }

    #[test]
    fn buttons_that_dont_fit_go_on_the_next_line() {
        let labels = ["Check for updates", "Project page", "YouTube", "Support PixelPerch"];
        assert_eq!(button_rows(&labels, 900.0), [0, 0, 0, 0]);
        assert_eq!(button_rows(&labels, 460.0), [0, 0, 0, 1]);
        assert_eq!(button_rows(&labels, 10.0), [0, 1, 2, 3], "one a line at worst, never an empty line");
    }

    #[test]
    fn rows_of_a_card_touch_and_cards_stand_apart() {
        let (ys, total) = stack(&[50.0, 64.0, 50.0, 120.0], &[0..2, 2..3, 3..4]);
        assert_eq!(ys, [0.0, 50.0, 114.0 + CARD_GAP, 164.0 + 2.0 * CARD_GAP]);
        assert_eq!(total, 284.0 + 2.0 * CARD_GAP);
        assert_eq!(stack(&[], &[]), (vec![], 0.0));
    }

    #[test]
    fn the_pointer_is_over_the_topmost_thing() {
        let a = RectF { x: 0.0, y: 0.0, w: 100.0, h: 40.0 };
        let b = RectF { x: 60.0, y: 10.0, w: 20.0, h: 20.0 };
        let hits = [(a, Hit::Nav(0)), (b, Hit::OpenData)];
        assert_eq!(under(&hits, Some((70.0, 20.0))), Some(b));
        assert_eq!(under(&hits, Some((10.0, 20.0))), Some(a));
        assert_eq!(under(&hits, Some((10.0, 50.0))), None);
        assert_eq!(under(&hits, None), None);
    }
}

/// Visible hit regions must never extend underneath the fixed header or footer.
fn clipped(r: RectF, clip: RectF) -> RectF {
    let x = r.x.max(clip.x);
    let y = r.y.max(clip.y);
    RectF { x, y, w: ((r.x + r.w).min(clip.x + clip.w) - x).max(0.0), h: ((r.y + r.h).min(clip.y + clip.h) - y).max(0.0) }
}
