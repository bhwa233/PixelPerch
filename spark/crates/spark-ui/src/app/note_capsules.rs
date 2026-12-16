use super::{Mode, WindowHost};
use crate::{notes, platform, screenshots::PinBounds, storage};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon,
    button::{Button, ButtonVariants},
};
use gpui_kit::prelude::*;
use gpui_kit::*;
use serde::{Deserialize, Serialize};
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    fs, io,
    path::Path,
    rc::Rc,
    time::{Duration, Instant},
};

const NOTE_PILL_WIDTH: i32 = 208;
const NOTE_PILL_STEP: i32 = NOTE_PILL_WIDTH + 8;
const HOVER_SUPPRESS_AFTER_ACTION: Duration = Duration::from_millis(350);
const PREVIEW_MIN_HEIGHT: i32 = 128;
const PREVIEW_MAX_HEIGHT: i32 = 320;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockEdge {
    Left,
    #[default]
    Right,
    Top,
    Bottom,
    Free,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CapsuleBarState {
    pub hidden: bool,
    pub topmost: bool,
    pub first: usize,
    pub edge: DockEdge,
    pub offset_y: i32,
    pub offset_x: i32,
    pub sizes: BTreeMap<i64, (i32, i32)>,
    pub card_bounds: BTreeMap<i64, PinBounds>,
    pub not_topmost: BTreeSet<i64>,
    pub anchor: Option<(uuid::Uuid, i32)>,
    pub collapsed: bool,
    pub note_ids: Vec<i64>,
}

impl Default for CapsuleBarState {
    fn default() -> Self {
        Self {
            hidden: false,
            topmost: true,
            first: 0,
            edge: DockEdge::Right,
            offset_y: 8,
            offset_x: 0,
            sizes: Default::default(),
            card_bounds: Default::default(),
            not_topmost: Default::default(),
            anchor: None,
            collapsed: false,
            note_ids: Vec::new(),
        }
    }
}

impl CapsuleBarState {
    fn load() -> Result<Self, String> {
        crate::storage::data_directory()
            .map_err(|e| e.to_string())
            .and_then(|dir| {
                Self::read(&dir)
                    .map_err(|e| format!("{}: {e}", dir.join("note-capsules.json").display()))
            })
    }

    pub fn read(data: &Path) -> crate::storage::Result<Self> {
        match fs::read(data.join("note-capsules.json")) {
            Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self, data: &Path) -> crate::storage::Result<()> {
        fs::create_dir_all(data)?;
        storage::write_atomic(
            &data.join("note-capsules.json"),
            &serde_json::to_vec_pretty(self)?,
        )?;
        Ok(())
    }
}

struct CapsuleHost(AnyWindowHandle, WeakEntity<CapsuleBarView>);
impl Global for CapsuleHost {}

pub(super) fn install(cx: &mut App) -> Result<(), String> {
    let state = CapsuleBarState::load()?;
    if !state.hidden {
        ensure_window(Some(state), cx)?;
        position_bar(cx);
    }
    Ok(())
}

fn ensure_window(
    initial: Option<CapsuleBarState>,
    cx: &mut App,
) -> Result<(AnyWindowHandle, WeakEntity<CapsuleBarView>), String> {
    if let Some(CapsuleHost(handle, view)) = cx.try_global::<CapsuleHost>() {
        return Ok((*handle, view.clone()));
    }
    let state = match initial {
        Some(state) => state,
        None => CapsuleBarState::load()?,
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(150.), px(240.)),
            cx,
        ))),
        kind: WindowKind::PopUp,
        titlebar: None,
        show: false,
        is_resizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let (handle, view) = WindowHost::open(options, Mode::Card, cx, |window, cx| {
        window.set_window_title("spark233 Note Capsules");
        cx.new(|cx| CapsuleBarView::new(state, cx))
    })?;
    let weak = view.downgrade();
    cx.set_global(CapsuleHost(handle, weak.clone()));
    Ok((handle, weak))
}

pub(super) fn is_topmost(id: i64, cx: &App) -> bool {
    if let Some(CapsuleHost(_, view)) = cx.try_global::<CapsuleHost>()
        && let Some(entity) = view.upgrade()
    {
        return !entity.read(cx).state.not_topmost.contains(&id);
    }
    CapsuleBarState::load().map_or(true, |state| !state.not_topmost.contains(&id))
}

pub(super) fn sync_topmost(id: i64, topmost: bool, cx: &mut App) {
    if id <= 0 {
        return;
    }
    if let Some(CapsuleHost(_, view)) = cx.try_global::<CapsuleHost>()
        && let Some(entity) = view.upgrade()
    {
        entity.update(cx, |bar, cx| {
            let changed = if topmost {
                bar.state.not_topmost.remove(&id)
            } else {
                bar.state.not_topmost.insert(id)
            };
            if changed {
                bar.persist(cx);
                cx.notify();
            }
        });
    }
}

pub(super) fn notify_changed(cx: &mut App) {
    if let Some(CapsuleHost(_, view)) = cx.try_global::<CapsuleHost>() {
        let _ = view.clone().update(cx, |_, cx| cx.notify());
    }
}

pub(crate) fn track_note(id: i64, bounds: Option<PinBounds>, cx: &mut App) {
    if id <= 0 {
        return;
    }
    if let Some(CapsuleHost(_, view)) = cx.try_global::<CapsuleHost>() {
        let mut changed = false;
        let _ = view.clone().update(cx, |bar, cx| {
            let added = !bar.state.note_ids.contains(&id);
            if added {
                bar.state.note_ids.push(id);
                changed = true;
            }
            if let Some(b) = bounds {
                if bar.state.card_bounds.insert(id, b) != Some(b) {
                    changed = true;
                }
                if bar.state.sizes.insert(id, (b.width, b.height)) != Some((b.width, b.height)) {
                    changed = true;
                }
            }
            if changed {
                bar.persist(cx);
            }
            if added || !bar.items.iter().any(|item| item.0 == id) {
                bar.reload_titles(cx);
            } else {
                cx.notify();
            }
        });
        if changed {
            position_bar(cx);
        }
        return;
    }
    if let Ok(mut state) = CapsuleBarState::load() {
        let mut changed = false;
        if !state.note_ids.contains(&id) {
            state.note_ids.push(id);
            changed = true;
        }
        if let Some(b) = bounds {
            if state.card_bounds.insert(id, b) != Some(b) {
                changed = true;
            }
            if state.sizes.insert(id, (b.width, b.height)) != Some((b.width, b.height)) {
                changed = true;
            }
        }
        if changed && let Ok(dir) = crate::storage::data_directory() {
            let _ = state.save(&dir);
        }
    }
}

pub(crate) fn refresh_note(id: i64, cx: &mut App) {
    if let Some(CapsuleHost(_, view)) = cx.try_global::<CapsuleHost>() {
        let _ = view.clone().update(cx, |bar, cx| {
            if bar.state.note_ids.contains(&id) {
                bar.reload_titles(cx);
            }
        });
    }
}

pub(crate) fn fold_note(id: i64, slot: usize, bounds: Option<PinBounds>, cx: &mut App) {
    let (handle, view) = match ensure_window(None, cx) {
        Ok(host) => host,
        Err(error) => return platform::startup_error(error, cx).detach(),
    };
    let _ = handle.update(cx, |_, _, cx| {
        let _ = view.update(cx, |bar, cx| {
            if let Some(old) = bar.state.note_ids.iter().position(|note| *note == id) {
                if slot <= bar.state.note_ids.len() {
                    bar.state.note_ids.remove(old);
                    let target = slot
                        .saturating_sub(usize::from(old < slot))
                        .min(bar.state.note_ids.len());
                    bar.state.note_ids.insert(target, id);
                }
            } else {
                let index = slot.min(bar.state.note_ids.len());
                bar.state.note_ids.insert(index, id);
            }
            bar.state.hidden = false;
            if let Some(b) = bounds {
                bar.state.card_bounds.insert(id, b);
                bar.state.sizes.insert(id, (b.width, b.height));
            }
            bar.suppress_hover(cx);
            bar.persist(cx);
            bar.reload_titles(cx);
        });
    });
    position_bar(cx);
}

fn close_preview(cx: &mut App) {
    if let Some(CapsuleHost(_, view)) = cx.try_global::<CapsuleHost>() {
        let _ = view.clone().update(cx, |bar, cx| {
            bar.suppress_hover(cx);
            cx.notify();
        });
    }
}

fn create_card(body: String, cx: &mut App) {
    let Some(super::NotesWindow(_, view)) = cx.try_global::<super::NotesWindow>() else {
        return;
    };
    let Some(view) = view.upgrade() else {
        return;
    };
    let commands = view.read(cx).card_commands();
    let bounds = match card_bounds(cursor()) {
        Ok(bounds) => bounds,
        Err(error) => {
            platform::startup_error(error.to_string(), cx).detach();
            return;
        }
    };
    if let Err(error) = super::note_cards::new_draft(commands, Some(bounds), body, cx) {
        platform::startup_error(error, cx).detach();
    }
}

fn capsule_side_bounds(id: i64, cx: &mut App) -> Option<PinBounds> {
    let entity = cx.try_global::<CapsuleHost>().and_then(|h| h.1.upgrade())?;
    let monitor = entity.update(cx, |bar, cx| bar.current_monitor(cx))?;
    let bar = entity.read(cx);
    let i = bar.items.iter().position(|item| item.0 == id)?;
    let work = monitor.work;
    let physical = |n: i32| (n as f32 * monitor.scale).round() as i32;
    let work_w = (work.right - work.left).max(1);
    let work_h = (work.bottom - work.top).max(1);
    let (raw_w, raw_h) = bar
        .state
        .sizes
        .get(&id)
        .copied()
        .or_else(|| bar.state.card_bounds.get(&id).map(|b| (b.width, b.height)))
        .unwrap_or((physical(315), physical(255)));
    let width = raw_w.clamp(physical(220), work_w);
    let height = raw_h.clamp(physical(160), work_h);
    let l = bar.origin.get().1;
    let (ix, iy) = l.item(i);
    let left = work.left + physical(l.x + ix);
    let top = work.top + physical(l.y + iy);
    let (x, y) = if l.horizontal {
        let below = top + physical(40);
        let room_below = (work.bottom - below).max(0);
        let room_above = (top - physical(8) - work.top).max(0);
        let y = if room_below >= height || room_below >= room_above {
            below.min((work.bottom - height).max(work.top))
        } else {
            (top - physical(8) - height).max(work.top)
        };
        (
            left.clamp(work.left, (work.right - width).max(work.left)),
            y,
        )
    } else {
        let before = work.left + physical(l.x - 8);
        let after = work.left + physical(l.x + l.width + 8);
        let room_left = (before - work.left).max(0);
        let room_right = (work.right - after).max(0);
        let x = if room_right >= width || room_right >= room_left {
            after.min((work.right - width).max(work.left))
        } else {
            (before - width).max(work.left)
        };
        (x, top.clamp(work.top, (work.bottom - height).max(work.top)))
    };
    Some(PinBounds {
        x,
        y,
        width,
        height,
    })
}

fn open_note(id: i64, edit: bool, focus_card: bool, cx: &mut App) {
    close_preview(cx);
    if super::note_cards::has_card(id, cx) {
        if focus_card || !super::note_cards::is_visible(id, cx) {
            super::note_cards::focus(id, cx);
            super::note_cards::highlight(id, cx);
        }
        if edit {
            super::note_cards::edit_body(id, cx);
        }
        return;
    }
    if let Some(bounds) = capsule_side_bounds(id, cx) {
        restore_card(id, bounds, edit, focus_card, cx);
        return;
    }
    let saved_size = cx
        .try_global::<CapsuleHost>()
        .and_then(|h| h.1.upgrade())
        .and_then(|v| v.read(cx).state.sizes.get(&id).copied());
    let pos = cursor();
    match card_bounds(pos) {
        Ok(mut b) => {
            if let Some((w, h)) = saved_size {
                b.width = w;
                b.height = h;
                b.x = pos.0 - w / 2;
                b.y = pos.1 - h / 2;
            }
            restore_card(id, b, edit, focus_card, cx);
        }
        Err(e) => platform::startup_error(e.to_string(), cx).detach(),
    }
}

fn toggle_card_visibility(id: i64, cx: &mut App) {
    close_preview(cx);
    if super::note_cards::is_visible(id, cx) {
        super::note_cards::fold(id, cx);
    } else if super::note_cards::has_card(id, cx) {
        super::note_cards::focus(id, cx);
    } else {
        open_note(id, false, false, cx);
    }
}

fn remove_desktop_note(id: i64, cx: &mut App) {
    close_preview(cx);
    if super::note_cards::has_card(id, cx) {
        if let Err(error) = super::note_cards::unpin(id, cx) {
            platform::startup_error(error, cx).detach();
        }
    } else {
        remove_from_queue(id, cx);
    }
}

fn restore_card(id: i64, bounds: PinBounds, edit: bool, focus_card: bool, cx: &mut App) {
    let Some(super::NotesWindow(_, panel)) = cx.try_global::<super::NotesWindow>() else {
        return;
    };
    let Some(panel) = panel.upgrade() else {
        return;
    };
    let shared = panel.read(cx).editor_for(id);
    let commands = panel.read(cx).card_commands();
    let load = cx.background_spawn(async move { notes::service::active_note(id) });
    cx.spawn(async move |cx| {
        let result = load.await;
        cx.update(|cx| match result {
            Ok(note) => {
                match super::note_cards::display(note, shared, Some(bounds), commands, cx) {
                    Ok(()) => {
                        if focus_card || edit {
                            super::note_cards::focus(id, cx);
                        }
                        if edit {
                            super::note_cards::edit_body(id, cx);
                        }
                    }
                    Err(error) => platform::startup_error(error, cx).detach(),
                }
            }
            Err(error) => platform::startup_error(error.to_string(), cx).detach(),
        });
    })
    .detach();
}

fn card_bounds(point: (i32, i32)) -> io::Result<PinBounds> {
    let monitor = platform::host::monitor_at(windows_sys::Win32::Foundation::POINT {
        x: point.0,
        y: point.1,
    })
    .ok_or_else(|| io::Error::other("Could not find the display at the cursor"))?;
    let scale = platform::launcher_position::Monitor::read(monitor.display)?.scale;
    let width = ((315. * scale).round() as i32).min(monitor.work.right - monitor.work.left);
    let height = ((255. * scale).round() as i32).min(monitor.work.bottom - monitor.work.top);
    Ok(PinBounds {
        x: (point.0 - width / 2).clamp(monitor.work.left, monitor.work.right - width),
        y: (point.1 - height / 2).clamp(monitor.work.top, monitor.work.bottom - height),
        width,
        height,
    })
}

pub(crate) fn remove_from_queue(id: i64, cx: &mut App) {
    if let Some(CapsuleHost(_, view)) = cx.try_global::<CapsuleHost>() {
        let _ = view.clone().update(cx, |bar, cx| bar.remove_note(id, cx));
    }
}

fn hide_bar(cx: &mut App) {
    if let Some(CapsuleHost(handle, _)) = cx.try_global::<CapsuleHost>() {
        let handle = *handle;
        let _ = handle.update(cx, |_, window, cx| WindowHost::hide(window, cx, false));
    }
}

pub(super) fn watch_card(id: i64, cx: &mut App) {
    let Some(CapsuleHost(_, view)) = cx.try_global::<CapsuleHost>() else {
        return;
    };
    let _ = view.clone().update(cx, |bar, cx| {
        if bar.state.hidden {
            return;
        }
        let original_hidden = bar.state.hidden;
        let original_collapsed = bar.state.collapsed;
        bar.slot = None;
        let original_monitor = bar.monitor;
        bar.member = Some(MemberDrag {
            id,
            start: cursor(),
            moved: true,
            grab: (0., 0.),
            from_capsule: false,
            original_monitor,
            original_hidden,
            original_collapsed,
            click_count: 0,
        });
        cx.notify();
    });
}

pub(crate) fn toggle_bar(cx: &mut App) {
    let (_, view) = match ensure_window(None, cx) {
        Ok(host) => host,
        Err(error) => return platform::startup_error(error, cx).detach(),
    };
    let _ = view.update(cx, |bar, cx| {
        bar.state.hidden = !bar.state.hidden;
        if bar.state.hidden {
            bar.suppress_hover(cx);
            cx.notify();
        } else {
            bar.reload_titles(cx);
        }
        bar.persist(cx);
    });
    position_bar(cx);
}

pub(super) fn apply_topmost(cx: &mut App) {
    position_bar(cx);
}

fn position_bar(cx: &mut App) {
    let Some(CapsuleHost(handle, view)) = cx.try_global::<CapsuleHost>() else {
        return;
    };
    let (handle, view) = (*handle, view.clone());
    let _ = handle.update(cx, |_, window, cx| {
        let Some(entity) = view.upgrade() else { return };
        if let Some(mon) = entity.update(cx, |bar, cx| bar.current_monitor(cx)) {
            let bar = entity.read(cx);
            let physical = |n: i32| (n as f32 * mon.scale).round() as i32;
            let work = mon.work;
            let layout = bar.layout(work, mon.scale);
            let x = work.left + physical(layout.x);
            let y = work.top + physical(layout.y);
            let width = physical(layout.width);
            let height = physical(if layout.horizontal {
                32
            } else {
                32 + layout.capacity as i32 * 40
            });
            let origin = (0., 0.);
            if bar.origin.replace((origin, layout)) != (origin, layout) {
                entity.update(cx, |_, cx| cx.notify());
            }
            let bar = entity.read(cx);
            let bounds = PinBounds {
                x,
                y,
                width,
                height,
            };
            let client = windows_sys::Win32::Foundation::RECT {
                left: x,
                top: y,
                right: x + width,
                bottom: y + height,
            };
            if !super::desktop_cards_view::capsule_visible(bounds, bar.state.hidden, cx) {
                if platform::visible(window) {
                    entity.update(cx, |bar, cx| bar.suppress_hover(cx));
                    WindowHost::hide(window, cx, false);
                    if let Some(host) = cx.try_global::<OverlayHost>() {
                        let _ = host.0.update(cx, |_, window, _| platform::hide(window));
                    }
                }
                return;
            }
            match platform::fit_client_bounds(
                window,
                client,
                bar.drag.is_some()
                    || (bar.state.topmost && super::desktop_cards_view::cards_topmost(bounds, cx)),
            ) {
                Ok(true) => window.bounds_changed(cx),
                Ok(false) => (),
                Err(error) => platform::startup_error(error.to_string(), cx).detach(),
            }
            if !platform::visible(window) {
                WindowHost::show(window, cx);
            }
        }
    });
}

struct CapsuleBarView {
    member: Option<MemberDrag>,
    slot: Option<usize>,
    scale: f32,
    state: CapsuleBarState,
    items: Vec<(i64, String, String)>,
    title_load: Option<Task<()>>,
    monitor: Option<DisplayId>,
    monitor_failed: bool,
    press: Option<Press>,
    drag: Option<Drag>,
    highlighted: Option<i64>,
    preview: Option<i64>,
    hovered_note: Option<i64>,
    hint_task: Option<Task<()>>,
    hint_text: Option<&'static str>,
    last_cursor: Option<((i32, i32), Instant)>,
    suppress_hover_until: Option<Instant>,
    preview_watch: Option<Task<()>>,
    watch_target: Option<(i64, PinBounds, (i32, i32))>,
    overlay_bounds: Option<PinBounds>,
    overlay_visible: bool,
    hover: Option<Task<()>>,
    origin: std::cell::Cell<((f32, f32), Layout)>,
    hit_bounds: Rc<RefCell<Vec<Bounds<ScaledPixels>>>>,
}

impl CapsuleBarView {
    fn new(state: CapsuleBarState, cx: &mut Context<Self>) -> Self {
        let monitor = state
            .anchor
            .and_then(|(id, _)| {
                cx.displays()
                    .into_iter()
                    .find(|d| d.uuid().ok() == Some(id))
                    .map(|d| d.id())
            })
            .or_else(|| platform::host::cursor_monitor().map(|m| m.display));
        let mut bar = Self {
            member: None,
            slot: None,
            scale: 1.,
            state,
            items: Vec::new(),
            title_load: None,
            monitor,
            monitor_failed: false,
            press: None,
            drag: None,
            highlighted: None,
            preview: None,
            hovered_note: None,
            hint_task: None,
            hint_text: None,
            last_cursor: None,
            suppress_hover_until: None,
            preview_watch: None,
            watch_target: None,
            overlay_bounds: None,
            overlay_visible: false,
            hover: None,
            origin: Default::default(),
            hit_bounds: Rc::default(),
        };
        bar.reload_titles(cx);
        bar
    }

    fn show_hint(&mut self, text: &'static str, cx: &mut Context<Self>) {
        if self.drag.is_some() || self.press.is_some() || self.member.is_some() {
            return;
        }
        if self.hint_text == Some(text) && self.hint_task.is_some() {
            return;
        }
        self.hint_text = Some(text);
        self.hint_task = Some(cx.spawn(async move |view, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;
            let _ = view.update(cx, |bar, cx| {
                if bar.hint_text != Some(text)
                    || bar.state.hidden
                    || bar.drag.is_some()
                    || bar.press.is_some()
                    || bar.member.is_some()
                {
                    return;
                }
                let anchor = cursor();
                cx.defer(move |cx| display_hint(text, anchor, cx));
            });
        }));
    }

    fn clear_hint(&mut self, text: Option<&'static str>, cx: &mut App) {
        if text.is_some() && self.hint_text != text {
            return;
        }
        self.hint_text = None;
        self.hint_task = None;
        cx.defer(hide_hint);
    }

    fn suppress_hover(&mut self, cx: &mut App) {
        self.hover = None;
        self.hovered_note = None;
        self.preview = None;
        self.preview_watch = None;
        self.watch_target = None;
        self.overlay_bounds = None;
        self.clear_hint(None, cx);
        // Brief cooldown prevents immediately re-opening a preview when the pointer stays on the
        // same pill right after clicking, folding, or finishing a drag.
        self.suppress_hover_until = Some(Instant::now() + HOVER_SUPPRESS_AFTER_ACTION);
    }

    fn current_monitor(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<platform::launcher_position::Monitor> {
        use platform::launcher_position::Monitor;
        use windows_sys::Win32::Foundation::ERROR_INVALID_MONITOR_HANDLE;

        let display = self.drag.as_ref().map(|d| d.display).or(self.monitor);
        let result = match display.map(Monitor::read) {
            Some(Err(e)) if e.raw_os_error() != Some(ERROR_INVALID_MONITOR_HANDLE as i32) => Err(e),
            Some(Ok(m)) => Ok(m),
            _ => {
                // Windows invalidates HMONITOR on display changes. Use the live cursor
                // monitor as at startup, including when a cancelled drag restores its origin.
                self.drag = None;
                self.press = None;
                self.monitor = platform::host::cursor_monitor().map(|m| m.display);
                if let Some(member) = self.member.as_mut() {
                    member.original_monitor = self.monitor;
                }
                self.monitor
                    .ok_or_else(|| io::Error::other("No display available for note capsules"))
                    .and_then(Monitor::read)
            }
        };
        // Positioning can run every frame. Report a continuous outage only once.
        if let Err(error) = &result
            && !self.monitor_failed
        {
            platform::startup_error(error.to_string(), cx).detach();
        }
        self.monitor_failed = result.is_err();
        result.ok()
    }

    fn persist(&self, cx: &App) {
        let save = || -> crate::storage::Result<()> {
            self.state.save(&crate::storage::data_directory()?)
        };
        if let Err(error) = save() {
            let label = crate::i18n::tr("胶囊布局保存失败", "Could not save capsule layout");
            platform::startup_error(format!("{label}: {error}"), cx).detach();
        }
    }

    fn reload_titles(&mut self, cx: &mut Context<Self>) {
        let ids = self.state.note_ids.clone();
        let job = cx.background_spawn(async move { notes::service::capsule_titles(&ids) });
        self.title_load = Some(cx.spawn(async move |view, cx| {
            let result = job.await;
            let _ = view.update(cx, |bar, cx| match result {
                Ok(mut items) => {
                    bar.items = bar
                        .state
                        .note_ids
                        .iter()
                        .filter_map(|id| items.remove(id).map(|(title, body)| (*id, title, body)))
                        .collect();
                    cx.defer(position_bar);
                    cx.notify();
                }
                Err(error) => platform::startup_error(error.to_string(), cx).detach(),
            });
        }));
    }

    fn layout(&self, work: windows_sys::Win32::Foundation::RECT, scale: f32) -> Layout {
        let w = ((work.right - work.left) as f32 / scale).round() as i32;
        let h = ((work.bottom - work.top) as f32 / scale).round() as i32;
        let count = if self.state.collapsed {
            0
        } else {
            self.items.len()
        };
        let master = master_width(self.items.len());
        let edge = self.state.edge;
        let span = if edge == DockEdge::Top {
            work.right - work.left
        } else {
            work.bottom - work.top
        };
        let offset = self
            .state
            .anchor
            .filter(|(_, old)| *old > 0)
            .map_or(self.state.offset_y as f32, |(_, old)| {
                self.state.offset_y as f32 * span as f32 / old as f32
            })
            / scale;
        let (mx, my) = self
            .drag
            .as_ref()
            .map(|d| d.pos)
            .unwrap_or_else(|| match edge {
                DockEdge::Left => (0., offset),
                DockEdge::Right => ((w - master) as f32, offset),
                DockEdge::Top => (offset, 0.),
                DockEdge::Bottom => (self.state.offset_x as f32 / scale, (h - 32) as f32),
                DockEdge::Free => {
                    nearest(
                        self.state.offset_x as f32 / scale,
                        offset,
                        (w - master) as f32,
                        (h - 32) as f32,
                    )
                    .1
                }
            });
        // A restored monitor may have a smaller work area than when the group was saved.
        let mx = (mx.round() as i32).clamp(0, (w - master).max(0));
        let my = (my.round() as i32).clamp(0, (h - 32).max(0));
        let horizontal = edge == DockEdge::Top && self.drag.is_none();
        // Only whole pills fit inside the monitor work area. The wheel exposes all other rows.
        let available = if horizontal {
            (w - master).max(0) / NOTE_PILL_STEP
        } else {
            (h - 32).max(0) / 40
        } as usize;
        let extra = usize::from(
            self.slot.is_some()
                && self.member.is_some_and(|m| {
                    !m.from_capsule && !self.items.iter().any(|item| item.0 == m.id)
                })
                && !self.state.collapsed,
        );
        let capacity = (count + extra).min(available);
        let first = self.state.first.min(count.saturating_sub(capacity));
        let rows = if horizontal { 0 } else { capacity as i32 * 40 };
        let width = if horizontal {
            master + capacity as i32 * NOTE_PILL_STEP
        } else if capacity == 0 {
            master
        } else {
            NOTE_PILL_WIDTH
        };
        let up = my + 32 + rows > h && my > h - 32 - my;
        let x = mx.clamp(0, (w - width).max(0));
        let y = (my - if up { rows } else { 0 }).clamp(0, (h - 32 - rows).max(0));
        Layout {
            x,
            y,
            width,
            master_x: if horizontal { 0 } else { mx - x },
            master_y: if up { rows } else { 0 },
            up,
            horizontal,
            first,
            capacity,
        }
    }
    fn restore_member_state(&mut self, member: MemberDrag, cx: &mut Context<Self>) {
        self.monitor = member.original_monitor;
        self.state.hidden = member.original_hidden;
        self.state.collapsed = member.original_collapsed;
        self.slot = None;
        self.persist(cx);
        cx.defer(position_bar);
        if member.original_hidden {
            cx.defer(hide_bar);
        }
    }

    fn remove_note(&mut self, id: i64, cx: &mut Context<Self>) {
        if self.preview == Some(id) {
            self.preview = None;
            self.preview_watch = None;
            self.watch_target = None;
            self.overlay_bounds = None;
        }
        self.clear_hint(None, cx);
        self.state.sizes.remove(&id);
        self.state.card_bounds.remove(&id);
        self.state.not_topmost.remove(&id);
        self.state.note_ids.retain(|note| *note != id);
        self.items.retain(|note| note.0 != id);
        self.persist(cx);
        cx.defer(position_bar);
        cx.notify();
    }

    fn toggle_note_topmost(&mut self, id: i64, cx: &mut Context<Self>) {
        let topmost = if self.state.not_topmost.remove(&id) {
            true
        } else {
            self.state.not_topmost.insert(id);
            false
        };
        self.persist(cx);
        cx.defer(move |cx| super::note_cards::set_topmost(id, topmost, cx));
        cx.notify();
    }
}

fn master_width(count: usize) -> i32 {
    104 + 10 * (count.to_string().len() as i32 - 1)
}

pub(super) fn highlight(note: Option<i64>, cx: &mut App) {
    if let Some(CapsuleHost(_, view)) = cx.try_global::<CapsuleHost>() {
        let _ = view.clone().update(cx, |bar, cx| {
            bar.highlighted = note;
            cx.notify();
        });
    }
}

fn cursor() -> (i32, i32) {
    let mut p = windows_sys::Win32::Foundation::POINT::default();
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

struct Press {
    start: (i32, i32),
    grab: (f32, f32),
    scale: f32,
}
#[derive(Clone, Copy)]
struct MemberDrag {
    id: i64,
    start: (i32, i32),
    moved: bool,
    grab: (f32, f32),
    from_capsule: bool,
    original_monitor: Option<DisplayId>,
    original_hidden: bool,
    original_collapsed: bool,
    click_count: usize,
}
#[derive(Clone, Copy, Default, PartialEq)]
struct Layout {
    x: i32,
    y: i32,
    width: i32,
    master_x: i32,
    master_y: i32,
    up: bool,
    horizontal: bool,
    first: usize,
    capacity: usize,
}
impl Layout {
    fn visible(self, i: usize) -> bool {
        i >= self.first && i - self.first < self.capacity
    }
    fn item(self, i: usize) -> (i32, i32) {
        let n = i as i32 - self.first as i32;
        if self.horizontal {
            (
                self.master_x + self.width - NOTE_PILL_STEP * self.capacity as i32
                    + 8
                    + NOTE_PILL_STEP * n,
                0,
            )
        } else {
            (0, self.master_y + (n + 1) * if self.up { -40 } else { 40 })
        }
    }
    fn insertion(self, x: f32, y: f32, count: usize) -> Option<usize> {
        let x = x - self.x as f32;
        let y = y - (self.y + self.master_y) as f32;
        let y = if self.up { 32. - y } else { y };
        if self.horizontal
            && (0. ..=32.).contains(&y)
            && x > master_width(count) as f32
            && x <= self.width as f32
        {
            return Some(
                (self.first
                    + ((x - master_width(count) as f32 + (NOTE_PILL_WIDTH as f32 / 2. - 16.))
                        / NOTE_PILL_STEP as f32) as usize)
                    .min(count),
            );
        }
        if (0. ..=32.).contains(&y)
            && (self.master_x as f32..=(self.master_x + master_width(count)) as f32).contains(&x)
        {
            return Some(count);
        }
        // Include the existing 8 DIP gaps so crossing between rows never tears off a note.
        if !self.horizontal
            && count > 0
            && (0. ..=NOTE_PILL_WIDTH as f32).contains(&x)
            && (32. ..=40. + (count - self.first) as f32 * 40.).contains(&y)
        {
            return Some((self.first + ((y - 16.) / 40.) as usize).min(count));
        }
        None
    }
}
fn nearest(x: f32, y: f32, right: f32, bottom: f32) -> (DockEdge, (f32, f32)) {
    let (_, edge, pos) = [
        (x, DockEdge::Left, (0., y)),
        (right - x, DockEdge::Right, (right, y)),
        (y, DockEdge::Top, (x, 0.)),
        (bottom - y, DockEdge::Bottom, (x, bottom)),
    ]
    .into_iter()
    .min_by(|a, b| a.0.total_cmp(&b.0))
    .unwrap();
    (edge, pos)
}
struct Drag {
    display: DisplayId,
    pos: (f32, f32),
    scale: f32,
    work: windows_sys::Win32::Foundation::RECT,
}
fn native_menu(hwnd: windows_sys::Win32::Foundation::HWND, labels: &[&str]) -> io::Result<i32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let (x, y) = cursor();
    unsafe {
        let menu = CreatePopupMenu();
        if menu.is_null() {
            return Err(io::Error::last_os_error());
        }
        for (i, label) in labels.iter().enumerate() {
            let text: Vec<_> = label.encode_utf16().chain([0]).collect();
            if AppendMenuW(menu, MF_STRING, i + 1, text.as_ptr()) == 0 {
                let error = io::Error::last_os_error();
                DestroyMenu(menu);
                return Err(error);
            }
        }
        let choice = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            x,
            y,
            0,
            hwnd,
            std::ptr::null(),
        );
        DestroyMenu(menu);
        Ok(choice)
    }
}
impl MemberDrag {
    fn bounds(self, pos: (i32, i32), saved: Option<(i32, i32)>) -> io::Result<PinBounds> {
        let m = platform::host::monitor_at(windows_sys::Win32::Foundation::POINT {
            x: pos.0,
            y: pos.1,
        })
        .ok_or_else(|| io::Error::other("Could not find the display at the cursor"))?;
        let scale = platform::launcher_position::Monitor::read(m.display)?.scale;
        let (w, h) =
            saved.unwrap_or(((315. * scale).round() as i32, (255. * scale).round() as i32));
        let width = w.min(m.work.right - m.work.left);
        let height = h.min(m.work.bottom - m.work.top);
        Ok(PinBounds {
            x: (pos.0 - (self.grab.0 * scale).round() as i32)
                .clamp(m.work.left, m.work.right - width),
            y: (pos.1 - (self.grab.1 * scale).round() as i32)
                .clamp(m.work.top, m.work.bottom - height),
            width,
            height,
        })
    }
}
impl CapsuleBarView {
    fn moving_toward_overlay(&self, current: (i32, i32)) -> bool {
        let (Some(bounds), Some((prev, at))) = (self.overlay_bounds, self.last_cursor) else {
            return false;
        };
        if at.elapsed() > Duration::from_millis(200) {
            return false;
        }
        let vx = current.0 - prev.0;
        let vy = current.1 - prev.1;
        if vx == 0 && vy == 0 {
            return false;
        }
        let layout = self.origin.get().1;
        if layout.horizontal {
            let below = bounds.y >= current.1;
            let toward_y = if below { vy > 1 } else { vy < -1 };
            toward_y && vy.abs() >= vx.abs()
        } else {
            let panel_center_x = bounds.x + bounds.width / 2;
            let to_left = panel_center_x < current.0;
            let toward_x = if to_left { vx < -1 } else { vx > 1 };
            toward_x && vx.abs() >= vy.abs()
        }
    }

    fn hover_note(&mut self, id: i64, cx: &mut Context<Self>) {
        let now = Instant::now();
        let pos = cursor();
        let heading_to_overlay = self.preview.is_some() && self.moving_toward_overlay(pos);
        self.last_cursor = Some((pos, now));
        if self.suppress_hover_until.is_some_and(|until| now < until) {
            return;
        }
        if self.member.is_some()
            || self.press.is_some()
            || self.drag.is_some()
            || self.preview == Some(id)
            || (self.hovered_note == Some(id) && self.hover.is_some())
        {
            return;
        }
        self.hovered_note = Some(id);
        if self.preview.is_some() && !heading_to_overlay {
            self.hover = None;
            self.preview = Some(id);
            cx.notify();
            return;
        }
        // Keep the original 400 ms initial dwell; use a shorter 220 ms delay when the pointer
        // appears to be crossing diagonally toward the active preview panel.
        let delay = if heading_to_overlay {
            Duration::from_millis(220)
        } else {
            Duration::from_millis(400)
        };
        self.hover = Some(cx.spawn(async move |view, cx| {
            cx.background_executor().timer(delay).await;
            let _ = view.update(cx, |bar, cx| {
                bar.hovered_note = None;
                let Some(mon) = bar.current_monitor(cx) else {
                    return;
                };
                let layout = bar.origin.get().1;
                let Some(i) = bar.items.iter().position(|item| item.0 == id) else {
                    return;
                };
                if !layout.visible(i) || bar.state.hidden || bar.state.collapsed {
                    return;
                }
                let (x, y) = layout.item(i);
                let (mx, my) = cursor();
                let dx = (mx - mon.work.left) as f32 / mon.scale - (layout.x + x) as f32;
                let dy = (my - mon.work.top) as f32 / mon.scale - (layout.y + y) as f32;
                if (0.0..NOTE_PILL_WIDTH as f32).contains(&dx) && (0.0..32.0).contains(&dy) {
                    bar.preview = Some(id);
                    cx.notify();
                }
            });
        }));
    }

    fn track(&mut self, cx: &mut Context<Self>) {
        let Some(p) = &self.press else { return };
        let (x, y) = cursor();
        // Pane allows 5 DIP of pointer jitter during a click.
        if self.drag.is_none()
            && ((x - p.start.0) as f32).hypot((y - p.start.1) as f32) <= 5. * p.scale
        {
            return;
        }
        let Some(mon) = platform::host::monitor_at(windows_sys::Win32::Foundation::POINT { x, y })
        else {
            return;
        };
        let prev = self.drag.as_ref().filter(|d| d.display == mon.display);
        let scale = if let Some(d) = prev {
            d.scale
        } else {
            match platform::launcher_position::Monitor::read(mon.display) {
                Ok(m) => m.scale,
                Err(e) => {
                    self.press = None;
                    self.drag = None;
                    cx.defer(position_bar);
                    platform::startup_error(e.to_string(), cx).detach();
                    return;
                }
            }
        };
        let w = (mon.work.right - mon.work.left) as f32 / scale;
        let h = (mon.work.bottom - mon.work.top) as f32 / scale;
        let pos = (
            ((x - mon.work.left) as f32 / scale - p.grab.0)
                .clamp(0., (w - master_width(self.items.len()) as f32).max(0.)),
            ((y - mon.work.top) as f32 / scale - p.grab.1).clamp(0., (h - 32.).max(0.)),
        );
        self.drag = Some(Drag {
            display: mon.display,
            pos,
            scale,
            work: mon.work,
        });
        cx.defer(position_bar);
        self.hover = None;
        self.preview = None;
        cx.notify();
    }
    fn release(&mut self, _: &MouseUpEvent, _: &mut Window, cx: &mut Context<Self>) {
        if let Some(member) = self.member.take() {
            self.finish_member(member, cursor(), cx);
            cx.notify();
            return;
        }
        if self.press.is_some() {
            if self.drag.is_some() {
                self.track(cx);
            }
            self.finish_press(cx);
        }
    }
    fn finish_member(&mut self, member: MemberDrag, pos: (i32, i32), cx: &mut Context<Self>) {
        let slot = self.slot.take();
        if member.from_capsule && !member.moved {
            let edit = member.click_count >= 2;
            self.suppress_hover(cx);
            cx.defer(move |cx| open_note(member.id, edit, true, cx));
        } else if member.moved
            && member.from_capsule
            && let Some(slot) = slot
        {
            if let Some(old) = self.state.note_ids.iter().position(|n| *n == member.id) {
                self.state.note_ids.remove(old);
                let target = slot
                    .saturating_sub(usize::from(old < slot))
                    .min(self.state.note_ids.len());
                self.state.note_ids.insert(target, member.id);
                self.items
                    .sort_by_key(|item| self.state.note_ids.iter().position(|n| *n == item.0));
                self.persist(cx);
            }
            self.suppress_hover(cx);
        } else if member.moved && member.from_capsule {
            self.monitor = member.original_monitor;
            self.suppress_hover(cx);
            match member.bounds(pos, self.state.sizes.get(&member.id).copied()) {
                Ok(bounds) => cx.defer(move |cx| {
                    if !super::note_cards::move_to(member.id, bounds, cx) {
                        restore_card(member.id, bounds, false, true, cx);
                    }
                }),
                Err(e) => platform::startup_error(e.to_string(), cx).detach(),
            }
        } else if member.moved
            && let Some(slot) = slot
        {
            self.suppress_hover(cx);
            cx.defer(move |cx| super::note_cards::collect(Some(member.id), slot, cx));
        }
        if member.moved && (member.from_capsule || slot.is_some()) {
            cx.defer(position_bar);
        }
    }
    fn finish_press(&mut self, cx: &mut Context<Self>) {
        self.press = None;
        if let Some(d) = self.drag.take() {
            let w = d.work.right - d.work.left;
            let h = d.work.bottom - d.work.top;
            let (x, y) = d.pos;
            let (edge, _) = nearest(
                x,
                y,
                w as f32 / d.scale - master_width(self.items.len()) as f32,
                h as f32 / d.scale - 32.,
            );
            self.state.edge = edge;
            self.state.offset_x = (x * d.scale).round() as i32;
            self.state.offset_y = if edge == DockEdge::Top {
                self.state.offset_x
            } else {
                (y * d.scale).round() as i32
            };
            self.state.anchor = cx
                .displays()
                .into_iter()
                .find(|m| m.id() == d.display)
                .and_then(|m| m.uuid().ok())
                .map(|id| (id, if edge == DockEdge::Top { w } else { h }));
            self.monitor = Some(d.display);
            self.suppress_hover(cx);
            self.persist(cx);
            cx.defer(position_bar);
        } else {
            if self.items.is_empty() {
                cx.defer(|cx| create_card(String::new(), cx));
            } else {
                cx.defer(super::note_cards::bring_all_to_front);
            }
            self.suppress_hover(cx);
        }
        cx.notify();
    }
    fn frame(&mut self, cx: &mut Context<Self>) {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            GetAsyncKeyState, VK_ESCAPE, VK_LBUTTON,
        };
        if let Some(mut member) = self.member {
            let pos = cursor();
            let was_moved = member.moved;
            member.moved |= ((pos.0 - member.start.0) as f32)
                .hypot((pos.1 - member.start.1) as f32)
                > 5. * self.scale;
            if unsafe { GetAsyncKeyState(VK_ESCAPE as i32) } < 0 {
                self.member = None;
                self.suppress_hover(cx);
                self.restore_member_state(member, cx);
                cx.notify();
                return;
            }
            if member.moved {
                let previous = self.slot;
                let previous_display = self.monitor;
                let Some(m) = self.current_monitor(cx) else {
                    self.member = None;
                    self.restore_member_state(member, cx);
                    cx.notify();
                    return;
                };
                if previous_display != self.monitor {
                    member.original_monitor = self.monitor;
                    cx.defer(position_bar);
                }
                self.slot = {
                    self.layout(m.work, m.scale).insertion(
                        (pos.0 - m.work.left) as f32 / m.scale,
                        (pos.1 - m.work.top) as f32 / m.scale,
                        if self.state.collapsed {
                            0
                        } else {
                            self.items.len()
                        },
                    )
                }
                .map(|slot| {
                    if self.state.collapsed {
                        self.items.len()
                    } else {
                        slot
                    }
                });
                if !was_moved || (!member.from_capsule && previous.is_some() != self.slot.is_some())
                {
                    cx.defer(position_bar);
                }
                self.hover = None;
                self.preview = None;
            }
            if unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } >= 0 {
                self.member = None;
                self.finish_member(member, pos, cx);
            } else {
                self.member = Some(member);
            }
            cx.notify();
            return;
        }
        if self.drag.is_none() && self.press.is_none() {
            return;
        }
        if unsafe { GetAsyncKeyState(VK_ESCAPE as i32) } < 0 {
            self.drag = None;
            self.press = None;
            cx.defer(position_bar);
            cx.notify();
            return;
        }
        if self.press.is_some() {
            self.track(cx);
            if self.press.is_some() && unsafe { GetAsyncKeyState(VK_LBUTTON as i32) } >= 0 {
                self.finish_press(cx);
            }
            cx.notify();
        }
    }
}
struct HintHost(AnyWindowHandle, Entity<HintPopup>);
impl Global for HintHost {}

struct HintPopup {
    text: String,
}

impl Render for HintPopup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .size_full()
            .px(px(10.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(8.))
            .bg(preview_surface_bg(theme.is_dark()))
            .text_color(theme.foreground)
            .border_1()
            .border_color(theme.border)
            .text_size(px(12.))
            .whitespace_nowrap()
            .child(self.text.clone())
    }
}

fn hide_hint(cx: &mut App) {
    if let Some(host) = cx.try_global::<HintHost>() {
        let _ = host.0.update(cx, |_, window, _| platform::hide(window));
    }
}

fn display_hint(text: &'static str, anchor: (i32, i32), cx: &mut App) {
    let Some(mon) = platform::host::monitor_at(windows_sys::Win32::Foundation::POINT {
        x: anchor.0,
        y: anchor.1,
    })
    .and_then(|m| platform::launcher_position::Monitor::read(m.display).ok()) else {
        return;
    };
    let units: i32 = text.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
    let physical = |n: i32| (n as f32 * mon.scale).round() as i32;
    let work = mon.work;
    let width = physical((units * 7 + 22).max(48)).min((work.right - work.left).max(1));
    let height = physical(28).min((work.bottom - work.top).max(1));
    let x = (anchor.0 - width / 2).clamp(
        work.left + physical(4),
        (work.right - width - physical(4)).max(work.left),
    );
    let above = anchor.1 - height - physical(14);
    let below = anchor.1 + physical(20);
    let y = if above >= work.top + physical(4) {
        above
    } else {
        below.min((work.bottom - height - physical(4)).max(work.top))
    };
    let bounds = PinBounds {
        x,
        y,
        width,
        height,
    };
    if !super::desktop_cards_view::capsule_visible(bounds, false, cx) {
        hide_hint(cx);
        return;
    }
    if !cx.has_global::<HintHost>() {
        let options = WindowOptions {
            show: false,
            focus: false,
            titlebar: None,
            kind: WindowKind::PopUp,
            is_resizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        match WindowHost::open(options, Mode::Card, cx, |window, cx| {
            window.set_window_title("spark233 Capsule Hint");
            cx.new(|_| HintPopup {
                text: String::new(),
            })
        }) {
            Ok((handle, view)) => cx.set_global(HintHost(handle, view)),
            Err(error) => {
                platform::startup_error(error, cx).detach();
                return;
            }
        }
    }
    let host = cx.global::<HintHost>();
    let (handle, view) = (host.0, host.1.clone());
    let topmost = super::desktop_cards_view::cards_topmost(bounds, cx);
    let _ = handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            if v.text != text {
                v.text = text.to_owned();
                cx.notify();
            }
        });
        let rect = windows_sys::Win32::Foundation::RECT {
            left: bounds.x,
            top: bounds.y,
            right: bounds.x + bounds.width,
            bottom: bounds.y + bounds.height,
        };
        match platform::fit_client_bounds(window, rect, topmost) {
            Ok(changed) => {
                if changed {
                    window.bounds_changed(cx);
                }
                if !platform::visible(window) {
                    platform::show(window, false);
                }
            }
            Err(error) => platform::startup_error(error.to_string(), cx).detach(),
        }
    });
}

struct OverlayHost(AnyWindowHandle, Entity<Overlay>);
impl Global for OverlayHost {}

fn preview_height(body: &str) -> i32 {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return PREVIEW_MIN_HEIGHT;
    }
    let visual_lines: usize = trimmed
        .lines()
        .map(|line| {
            let units: usize = line.chars().map(|c| if c.is_ascii() { 1 } else { 2 }).sum();
            units.max(1).div_ceil(34)
        })
        .sum();
    (96 + visual_lines as i32 * 19).clamp(PREVIEW_MIN_HEIGHT, PREVIEW_MAX_HEIGHT)
}

fn preview_surface_bg(dark: bool) -> Rgba {
    rgb(if dark { 0x1c1c20 } else { 0xf6f6f8 })
}

struct Overlay {
    note_id: Option<i64>,
    title: String,
    body: String,
    pill: bool,
    copied: bool,
    copy_reset: Option<Task<()>>,
}

impl Render for Overlay {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let empty = self.body.trim().is_empty();
        div()
            .id("capsule-overlay")
            .size_full()
            .overflow_hidden()
            .flex()
            .flex_col()
            .justify_center()
            .px(px(14.))
            .rounded(px(14.))
            .bg(preview_surface_bg(theme.is_dark()))
            .text_color(theme.foreground)
            .when(self.pill, |d| d.border_1().border_color(theme.primary))
            .when(!self.pill, |d| d.border_1().border_color(theme.border))
            .text_size(px(12.))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(self.title.clone()),
            )
            .when(!self.pill, |d| {
                d.py(px(12.)).gap(px(8.)).child(
                    div()
                        .id(("preview-body", self.note_id.unwrap_or_default() as usize))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .when(empty, |d| {
                            d.text_color(theme.muted_foreground)
                                .child(crate::i18n::tr("暂无内容", "Empty note"))
                        })
                        .when(!empty, |d| d.child(self.body.clone())),
                )
            })
            .when(!self.pill, |d| {
                d.when_some(self.note_id, |d, _| {
                    let body_for_copy = self.body.clone();
                    let copied = self.copied;
                    d.child(
                        div().flex().justify_end().gap(px(6.)).child(
                            Button::new("copy-preview")
                                .ghost()
                                .icon(if copied {
                                    IconName::Check
                                } else {
                                    IconName::Copy
                                })
                                .label(if copied {
                                    crate::i18n::tr("已复制", "Copied")
                                } else {
                                    crate::i18n::tr("复制", "Copy")
                                })
                                .on_click(cx.listener(move |overlay, _, window, cx| {
                                    match platform::clipboard::write_text(
                                        window,
                                        body_for_copy.clone(),
                                    ) {
                                        Ok(()) => {
                                            overlay.copied = true;
                                            overlay.copy_reset =
                                                Some(cx.spawn(async move |view, cx| {
                                                    cx.background_executor()
                                                        .timer(Duration::from_millis(1200))
                                                        .await;
                                                    let _ = view.update(cx, |overlay, cx| {
                                                        overlay.copied = false;
                                                        cx.notify();
                                                    });
                                                }));
                                            cx.notify();
                                        }
                                        Err(error) => {
                                            platform::startup_error(error.to_string(), cx).detach()
                                        }
                                    }
                                })),
                        ),
                    )
                })
            })
    }
}

fn update_overlay(view: WeakEntity<CapsuleBarView>, cx: &mut App) {
    let Some(entity) = view.upgrade() else { return };
    let monitor = if entity.read(cx).preview.is_some() {
        let before = entity.read(cx).monitor;
        let monitor = entity.update(cx, |bar, cx| bar.current_monitor(cx));
        if before != entity.read(cx).monitor && monitor.is_some() {
            position_bar(cx);
        }
        monitor
    } else {
        None
    };
    let bar = entity.read(cx);
    let drag = bar.member.filter(|m| m.from_capsule && m.moved);
    let id = drag.map(|m| m.id).or(monitor.as_ref().and(bar.preview));
    let Some((i, (_, title, body))) = bar
        .items
        .iter()
        .enumerate()
        .find(|(_, item)| Some(item.0) == id)
    else {
        entity.update(cx, |bar, _| {
            bar.overlay_bounds = None;
            bar.watch_target = None;
            bar.preview_watch = None;
        });
        if let Some(host) = cx.try_global::<OverlayHost>() {
            let _ = host.0.update(cx, |_, window, _| platform::hide(window));
        }
        return;
    };
    let pill = drag.is_some() && bar.slot.is_some();
    let pos = cursor();
    let placement = (|| -> io::Result<PinBounds> {
        if let Some(m) = drag {
            let saved = if pill {
                Some((
                    (NOTE_PILL_WIDTH as f32 * bar.scale).round() as i32,
                    (32. * bar.scale).round() as i32,
                ))
            } else {
                bar.state.sizes.get(&m.id).copied()
            };
            return m.bounds(pos, saved);
        }
        let mon = monitor
            .as_ref()
            .ok_or_else(|| io::Error::other("Missing capsule monitor"))?;
        let work = mon.work;
        let physical = |n: i32| (n as f32 * mon.scale).round() as i32;
        let l = bar.origin.get().1;
        let (x, y) = l.item(i);
        let left = work.left + physical(l.x + x);
        let top = work.top + physical(l.y + y);
        let work_w = (work.right - work.left).max(1);
        let work_h = (work.bottom - work.top).max(1);
        let mut width = physical(300).min(work_w);
        let mut height = physical(preview_height(body)).min(work_h);
        let (x, y) = if l.horizontal {
            let below = top + physical(40);
            let room_below = (work.bottom - below).max(0);
            let room_above = (top - physical(8) - work.top).max(0);
            if room_below >= height || room_below >= room_above {
                height = height.min(room_below).max(1);
                (left.clamp(work.left, work.right - width), below)
            } else {
                height = height.min(room_above).max(1);
                (
                    left.clamp(work.left, work.right - width),
                    (top - physical(8) - height).max(work.top),
                )
            }
        } else {
            let before = work.left + physical(l.x - 8);
            let after = work.left + physical(l.x + l.width + 8);
            let room_left = (before - work.left).max(0);
            let room_right = (work.right - after).max(0);
            width = width.min(room_left.max(room_right)).max(1);
            let x = if room_right >= width {
                after
            } else {
                (before - width).max(work.left)
            };
            (x, top.clamp(work.top, work.bottom - height))
        };
        Ok(PinBounds {
            x,
            y,
            width,
            height,
        })
    })();
    let bounds = match placement {
        Ok(b) => b,
        Err(e) => {
            platform::startup_error(e.to_string(), cx).detach();
            return;
        }
    };
    if !super::desktop_cards_view::capsule_visible(bounds, bar.state.hidden, cx) {
        entity.update(cx, |bar, cx| bar.suppress_hover(cx));
        if let Some(host) = cx.try_global::<OverlayHost>() {
            let _ = host.0.update(cx, |_, window, _| platform::hide(window));
        }
        return;
    }
    let note_id = drag.is_none().then_some(id).flatten();
    let title = title.clone();
    let body = body.clone();
    if drag.is_none()
        && let Some(mon) = monitor.as_ref()
        && let Some(preview_id) = id
    {
        let layout = bar.origin.get().1;
        let (x, y) = layout.item(i);
        let scale = mon.scale;
        let physical = move |v: i32| (v as f32 * scale).round() as i32;
        let pill_left = mon.work.left + physical(layout.x + x);
        let pill_top = mon.work.top + physical(layout.y + y);
        let pill_right = pill_left + physical(NOTE_PILL_WIDTH);
        let pill_bottom = pill_top + physical(32);
        let target_key = (preview_id, bounds, (x, y));
        entity.update(cx, |bar, cx| {
            bar.overlay_bounds = Some(bounds);
            if bar.watch_target == Some(target_key) && bar.preview_watch.is_some() {
                return;
            }
            bar.watch_target = Some(target_key);
            // Separate HWNDs can miss mouse-leave. Keep the existing 250 ms crossing grace
            // and include the 8 DIP bridge between the pill and its preview panel.
            bar.preview_watch = Some(cx.spawn(async move |view, cx| {
                let mut outside = false;
                loop {
                    cx.background_executor()
                        .timer(Duration::from_millis(250))
                        .await;
                    let (mouse_x, mouse_y) = cursor();
                    let in_panel = (bounds.x..bounds.x + bounds.width).contains(&mouse_x)
                        && (bounds.y..bounds.y + bounds.height).contains(&mouse_y);
                    let in_pill = (pill_left..pill_right).contains(&mouse_x)
                        && (pill_top..pill_bottom).contains(&mouse_y);
                    let in_bridge = if layout.horizontal {
                        let bx0 = pill_left.min(bounds.x);
                        let bx1 = pill_right.max(bounds.x + bounds.width);
                        let by0 = pill_bottom.min(bounds.y + bounds.height);
                        let by1 = pill_top.max(bounds.y);
                        (bx0..bx1).contains(&mouse_x) && (by0..by1).contains(&mouse_y)
                    } else {
                        let bx0 = pill_right.min(bounds.x + bounds.width);
                        let bx1 = pill_left.max(bounds.x);
                        let by0 = pill_top.min(bounds.y);
                        let by1 = pill_bottom.max(bounds.y + bounds.height);
                        (bx0..bx1).contains(&mouse_x) && (by0..by1).contains(&mouse_y)
                    };
                    let inside = in_panel || in_pill || in_bridge;
                    if outside && !inside {
                        let _ = view.update(cx, |bar, cx| {
                            if bar.preview == Some(preview_id) {
                                bar.preview = None;
                                bar.hovered_note = None;
                                bar.watch_target = None;
                                bar.overlay_bounds = None;
                                cx.notify();
                            }
                        });
                        break;
                    }
                    outside = !inside;
                }
            }));
        });
    } else {
        entity.update(cx, |bar, _| {
            bar.overlay_bounds = None;
            bar.watch_target = None;
            bar.preview_watch = None;
        });
    }
    if !cx.has_global::<OverlayHost>() {
        let options = WindowOptions {
            show: false,
            focus: false,
            titlebar: None,
            kind: WindowKind::PopUp,
            is_resizable: false,
            window_background: WindowBackgroundAppearance::Transparent,
            ..Default::default()
        };
        match WindowHost::open(options, Mode::Card, cx, |window, cx| {
            window.set_window_title("spark233 Capsule Preview");
            cx.new(|_| Overlay {
                note_id: None,
                title: String::new(),
                body: String::new(),
                pill: false,
                copied: false,
                copy_reset: None,
            })
        }) {
            Ok((handle, view)) => cx.set_global(OverlayHost(handle, view)),
            Err(e) => {
                platform::startup_error(e, cx).detach();
                return;
            }
        }
    }
    let host = cx.global::<OverlayHost>();
    let (handle, view) = (host.0, host.1.clone());
    let topmost = drag.is_some() || super::desktop_cards_view::cards_topmost(bounds, cx);
    let _ = handle.update(cx, |_, window, cx| {
        view.update(cx, |v, cx| {
            let changed_note = v.note_id != note_id;
            let changed = changed_note || v.title != title || v.body != body || v.pill != pill;
            if changed {
                v.note_id = note_id;
                v.title = title;
                v.body = body;
                v.pill = pill;
                if changed_note {
                    v.copied = false;
                    v.copy_reset = None;
                }
                cx.notify();
            }
        });
        let rect = windows_sys::Win32::Foundation::RECT {
            left: bounds.x,
            top: bounds.y,
            right: bounds.x + bounds.width,
            bottom: bounds.y + bounds.height,
        };
        let placement = if drag.is_some() && !pill {
            platform::set_pin_bounds(window, bounds, topmost).map(|()| true)
        } else {
            platform::fit_client_bounds(window, rect, topmost)
        };
        match placement {
            Ok(changed) => {
                if changed {
                    window.bounds_changed(cx);
                }
                if !platform::visible(window) {
                    platform::show(window, false);
                }
            }
            Err(e) => platform::startup_error(e.to_string(), cx).detach(),
        }
    });
}

fn edge_rounding(el: Stateful<Div>, edge: DockEdge, dragging: bool) -> Stateful<Div> {
    if dragging {
        return el;
    }
    match edge {
        DockEdge::Right => el.rounded_r(px(0.)),
        DockEdge::Left => el.rounded_l(px(0.)),
        DockEdge::Top => el.rounded_t(px(0.)),
        DockEdge::Bottom => el.rounded_b(px(0.)),
        DockEdge::Free => el,
    }
}

fn edge_indicator(edge: DockEdge, dragging: bool, color: Hsla) -> Option<Div> {
    if dragging {
        return None;
    }
    let bar = match edge {
        DockEdge::Right => div().absolute().right_0().top_0().h_full().w(px(2.)),
        DockEdge::Left => div().absolute().left_0().top_0().h_full().w(px(2.)),
        DockEdge::Top => div().absolute().top_0().left_0().w_full().h(px(2.)),
        DockEdge::Bottom => div().absolute().bottom_0().left_0().w_full().h(px(2.)),
        DockEdge::Free => return None,
    };
    Some(bar.bg(color))
}
impl Render for CapsuleBarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.scale = window.scale_factor();
        if self.drag.is_some() || self.press.is_some() || self.member.is_some() {
            let view = cx.entity().downgrade();
            window.on_next_frame(move |_, cx| {
                let _ = view.update(cx, |bar, cx| bar.frame(cx));
            });
        }
        let hit_bounds = self.hit_bounds.clone();
        let ((ox, oy), layout) = self.origin.get();
        let count = self.items.len();
        let collapsed = self.state.collapsed;
        let moving = self.member.filter(|m| m.moved);
        let drag_overlay_source = moving
            .filter(|m| m.from_capsule)
            .and_then(|m| self.items.iter().position(|item| item.0 == m.id));
        let source = moving
            .filter(|m| m.from_capsule || self.slot.is_some())
            .and_then(|m| self.items.iter().position(|item| item.0 == m.id));
        let target = self
            .slot
            .map(|s| s - usize::from(source.is_some_and(|old| old < s)));
        let overlay = drag_overlay_source.map(|i| (i, true)).or_else(|| {
            self.preview
                .and_then(|id| self.items.iter().position(|item| item.0 == id))
                .map(|i| (i, false))
        });
        if self.preview.is_none() {
            self.preview_watch = None;
            self.watch_target = None;
            self.overlay_bounds = None;
        }
        if overlay.is_some() || self.overlay_visible {
            self.overlay_visible = overlay.is_some();
            let view = cx.entity().downgrade();
            cx.defer(move |cx| update_overlay(view, cx));
        }
        let theme = cx.theme();
        let accent = theme.primary;
        let ink = theme.primary_foreground;
        let fill = preview_surface_bg(theme.is_dark());
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let hover = theme.list_hover;
        let edge = self.state.edge;
        let dragging_bar = self.drag.is_some();
        let arrow = if layout.horizontal {
            if collapsed {
                IconName::ChevronRight
            } else {
                IconName::ChevronLeft
            }
        } else if collapsed != layout.up {
            IconName::ChevronDown
        } else {
            IconName::ChevronUp
        };
        let pill = || {
            div()
                .h(px(32.))
                .border_1()
                .border_color(accent)
                .overflow_hidden()
                .flex_shrink_0()
                .flex()
                .items_center()
                .text_size(px(12.))
                .cursor_pointer()
                .absolute()
                .rounded(px(16.))
        };
        div()
            .size_full()
            .flex()
            .gap(px(8.))
            .overflow_hidden()
            .on_scroll(cx.listener(move |bar, event: &ScrollEvent, _, cx| {
                if bar.member.is_some() || bar.press.is_some() || collapsed {
                    return;
                }
                let delta = event.delta.pixel_delta(px(40.));
                let amount = if delta.y == px(0.) { delta.x } else { delta.y };
                let step = f32::from(amount).signum() as isize;
                let next = layout
                    .first
                    .saturating_add_signed(-step)
                    .min(count.saturating_sub(layout.capacity));
                if next != layout.first {
                    bar.state.first = next;
                    bar.hover = None;
                    bar.preview = None;
                    bar.persist(cx);
                    cx.defer(position_bar);
                    cx.notify();
                }
            }))
            .on_mouse_move(cx.listener(|bar, e: &MouseMoveEvent, _, cx| {
                if e.dragging() && bar.drag.is_none() {
                    bar.track(cx);
                }
            }))
            .on_mouse_up(MouseButton::Left, cx.listener(Self::release))
            .on_mouse_up_out(MouseButton::Left, cx.listener(Self::release))
            .child({
                let master_hint = if count == 0 {
                    crate::i18n::tr("新建便签", "New note")
                } else {
                    crate::i18n::tr(
                        "点击前置所有桌面便签",
                        "Click to bring desktop notes to front",
                    )
                };
                edge_rounding(pill().id("capsule-master"), edge, dragging_bar)
                    .left(px(ox + layout.master_x as f32))
                    .top(px(oy + layout.master_y as f32))
                    .role(Role::Button)
                    .aria_label(if count == 0 {
                        crate::i18n::tr("新建便签", "New note")
                    } else {
                        crate::i18n::tr("前置所有桌面便签", "Bring desktop notes to front")
                    })
                    .on_hover(cx.listener(move |bar, over: &bool, _, cx| {
                        if *over {
                            bar.show_hint(master_hint, cx);
                        } else {
                            bar.clear_hint(Some(master_hint), cx);
                        }
                    }))
                    .on_click(cx.listener(|bar, event: &ClickEvent, _, cx| {
                        if matches!(event, ClickEvent::Keyboard(_)) {
                            bar.finish_press(cx);
                        }
                    }))
                    .w(px(master_width(count) as f32))
                    .px(px(8.))
                    .justify_between()
                    .bg(accent)
                    .text_color(ink)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|bar, e: &MouseDownEvent, window, cx| {
                            if bar.drag.is_some() {
                                return;
                            }
                            let ((x, y), l) = bar.origin.get();
                            let left = x + l.master_x as f32;
                            bar.hover = None;
                            bar.clear_hint(None, cx);
                            bar.press = Some(Press {
                                start: cursor(),
                                grab: (
                                    f32::from(e.position.x) - left,
                                    f32::from(e.position.y) - y - l.master_y as f32,
                                ),
                                scale: window.scale_factor(),
                            });
                            cx.notify();
                        }),
                    )
                    .when(self.slot.is_some(), |d| d.border_2().border_color(ink))
                    .on_mouse_up(
                        MouseButton::Right,
                        cx.listener(|bar, _, window, cx| {
                            use crate::i18n::tr;
                            bar.hover = None;
                            bar.preview = None;
                            bar.clear_hint(None, cx);
                            cx.notify();
                            let pin_label = if bar.state.topmost {
                                tr("取消胶囊置顶", "Disable always on top")
                            } else {
                                tr("胶囊置顶", "Always on top")
                            };
                            let hwnd = platform::hwnd(window);
                            // TrackPopupMenu pumps Windows messages; release the GPUI input borrow first.
                            cx.spawn(async move |view, cx| {
                                let choice = native_menu(
                                    hwnd,
                                    &[
                                        tr("新建便签", "New note"),
                                        tr("从剪贴板新建", "New note from clipboard"),
                                        tr("打开便签管理", "Open notes"),
                                        tr("显示所有桌面便签", "Show all desktop notes"),
                                        pin_label,
                                        tr("隐藏胶囊栏", "Hide capsule bar"),
                                    ],
                                );
                                let _ = view.update(cx, |bar, cx| match choice {
                                    Ok(4) => cx.defer(super::note_cards::show_all),
                                    Ok(5) => {
                                        bar.state.topmost = !bar.state.topmost;
                                        bar.persist(cx);
                                        cx.defer(position_bar);
                                    }
                                    Ok(6) => cx.defer(toggle_bar),
                                    Ok(1) => cx.defer(|cx| create_card(String::new(), cx)),
                                    Ok(2) => {
                                        cx.defer(|cx| match platform::clipboard::current_text() {
                                            Ok(body) => create_card(body.unwrap_or_default(), cx),
                                            Err(e) => {
                                                platform::startup_error(e.to_string(), cx).detach()
                                            }
                                        })
                                    }
                                    Ok(3) => cx.defer(|cx| {
                                        super::run_builtin_action(
                                            crate::launcher::commands::PaneBuiltinAction::OpenNotes,
                                            cx,
                                        )
                                    }),
                                    Err(e) => platform::startup_error(e.to_string(), cx).detach(),
                                    _ => (),
                                });
                            })
                            .detach();
                        }),
                    )
                    .child({
                        let create_hint = crate::i18n::tr("新建便签", "New note");
                        div()
                            .id("quick-create")
                            .role(Role::Button)
                            .aria_label(create_hint)
                            .size(px(22.))
                            .rounded_full()
                            .flex()
                            .items_center()
                            .justify_center()
                            .cursor_pointer()
                            .hover(move |style| style.bg(ink.opacity(0.14)))
                            .child(Icon::new(IconName::Plus).size(px(15.)))
                            .on_hover(cx.listener(move |bar, over: &bool, _, cx| {
                                if *over {
                                    bar.show_hint(create_hint, cx);
                                } else {
                                    bar.clear_hint(Some(create_hint), cx);
                                }
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|bar, _, _, cx| {
                                cx.stop_propagation();
                                bar.clear_hint(None, cx);
                                cx.defer(|cx| create_card(String::new(), cx));
                            }))
                    })
                    .when(count == 0, |d| {
                        d.child(crate::i18n::tr("新建便签", "New note"))
                    })
                    .when(count > 0, |d| {
                        let collapse_hint = if collapsed {
                            crate::i18n::tr("展开胶囊", "Expand capsules")
                        } else {
                            crate::i18n::tr("收起胶囊", "Collapse capsules")
                        };
                        d.child(count.to_string()).child(
                            div()
                                .id("toggle-collapse")
                                .role(Role::Button)
                                .aria_label(collapse_hint)
                                .size(px(22.))
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .hover(move |style| style.bg(ink.opacity(0.14)))
                                .child(Icon::new(arrow).size(px(12.)))
                                .on_hover(cx.listener(move |bar, over: &bool, _, cx| {
                                    if *over {
                                        bar.show_hint(collapse_hint, cx);
                                    } else {
                                        bar.clear_hint(Some(collapse_hint), cx);
                                    }
                                }))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|bar, _, _, cx| {
                                    cx.stop_propagation();
                                    bar.state.collapsed = !bar.state.collapsed;
                                    bar.suppress_hover(cx);
                                    bar.persist(cx);
                                    cx.defer(position_bar);
                                    cx.notify();
                                })),
                        )
                    })
            })
            .when(!collapsed, |bar| {
                bar.children(
                    self.items
                        .iter()
                        .enumerate()
                        .filter_map(|(i, (id, title, _))| {
                            let id = *id;
                            let index = i - usize::from(source.is_some_and(|s| s < i));
                            let index = index + usize::from(target.is_some_and(|t| t <= index));
                            if source == Some(i) || !layout.visible(index) {
                                return None;
                            }
                            let (x, y) = layout.item(index);
                            let selected = self.highlighted == Some(id) || self.preview == Some(id);
                            let visible = super::note_cards::is_visible(id, cx);
                            let topmost = !self.state.not_topmost.contains(&id);
                            let vis_hint = if visible {
                                crate::i18n::tr("折叠到胶囊", "Fold into capsule")
                            } else {
                                crate::i18n::tr("展开桌面便签", "Expand desktop note")
                            };
                            let pin_hint = if topmost {
                                crate::i18n::tr("取消便签置顶", "Disable note always on top")
                            } else {
                                crate::i18n::tr("置顶桌面便签", "Keep note on top")
                            };
                            let remove_hint = crate::i18n::tr(
                                "从桌面移除，保留便签",
                                "Remove from desktop and keep note",
                            );
                            let pl = px(10.);
                            let pr = if !dragging_bar && edge == DockEdge::Right {
                                px(7.)
                            } else {
                                px(6.)
                            };
                            let pill_el =
                                edge_rounding(pill().id(("capsule-note", i)), edge, dragging_bar)
                                    .left(px(ox + x as f32))
                                    .top(px(oy + y as f32))
                                    .border_1()
                                    .border_color(if selected {
                                        accent
                                    } else {
                                        accent.opacity(0.38)
                                    })
                                    .hover(move |style| {
                                        style.border_color(if selected {
                                            accent
                                        } else {
                                            accent.opacity(0.7)
                                        })
                                    })
                                    .on_mouse_up(
                                        MouseButton::Right,
                                        cx.listener(move |bar, _, window, cx| {
                                            use crate::i18n::tr;
                                            bar.hover = None;
                                            bar.preview = None;
                                            bar.clear_hint(None, cx);
                                            cx.defer(position_bar);
                                            cx.notify();
                                            let vis_label = if super::note_cards::is_visible(id, cx)
                                            {
                                                tr("折叠到胶囊", "Fold into capsule")
                                            } else {
                                                tr("展开桌面便签", "Expand desktop note")
                                            };
                                            let pin_label = if !bar.state.not_topmost.contains(&id)
                                            {
                                                tr("取消便签置顶", "Disable note always on top")
                                            } else {
                                                tr("置顶桌面便签", "Keep note on top")
                                            };
                                            let hwnd = platform::hwnd(window);
                                            // TrackPopupMenu pumps Windows messages; release the GPUI input borrow first.
                                            cx.spawn(async move |view, cx| {
                                                let choice = native_menu(
                                                    hwnd,
                                                    &[
                                                        vis_label,
                                                        tr("编辑便签", "Edit note"),
                                                        pin_label,
                                                        tr("从桌面移除", "Remove from desktop"),
                                                        tr("移到回收站", "Move to recycle bin"),
                                                    ],
                                                );
                                                let _ = view.update(cx, |bar, cx| match choice {
                                                    Ok(1) => cx.defer(move |cx| {
                                                        toggle_card_visibility(id, cx)
                                                    }),
                                                    Ok(2) => cx.defer(move |cx| {
                                                        open_note(id, true, true, cx)
                                                    }),
                                                    Ok(3) => bar.toggle_note_topmost(id, cx),
                                                    Ok(4) => cx.defer(move |cx| {
                                                        remove_desktop_note(id, cx)
                                                    }),
                                                    Ok(5) => cx.defer(move |cx| {
                                                        if let Some(super::NotesWindow(_, panel)) =
                                                            cx.try_global::<super::NotesWindow>()
                                                            && let Some(panel) = panel.upgrade()
                                                            && let Err(e) =
                                                        panel.read(cx).card_commands().try_send(
                                                            crate::notes::service::Command::Recycle(
                                                                id, true,
                                                            ),
                                                        )
                                                    {
                                                        platform::startup_error(e.to_string(), cx)
                                                            .detach();
                                                    }
                                                    }),
                                                    Err(e) => {
                                                        platform::startup_error(e.to_string(), cx)
                                                            .detach()
                                                    }
                                                    _ => (),
                                                });
                                            })
                                            .detach();
                                        }),
                                    )
                                    .w(px(NOTE_PILL_WIDTH as f32))
                                    .pl(pl)
                                    .pr(pr)
                                    .gap(px(2.))
                                    .bg(fill)
                                    .text_color(fg)
                                    .on_hover(cx.listener(move |bar, over: &bool, _, cx| {
                                        if *over {
                                            bar.hover_note(id, cx);
                                        } else if bar.hovered_note == Some(id) {
                                            bar.hovered_note = None;
                                            bar.hover = None;
                                        }
                                    }))
                                    .on_mouse_down(
                                        MouseButton::Left,
                                        cx.listener(move |bar, e: &MouseDownEvent, _, cx| {
                                            bar.hover = None;
                                            bar.hovered_note = None;
                                            bar.clear_hint(None, cx);
                                            bar.member = Some(MemberDrag {
                                                id,
                                                start: cursor(),
                                                moved: false,
                                                grab: (
                                                    f32::from(e.position.x) - ox - x as f32,
                                                    f32::from(e.position.y) - oy - y as f32,
                                                ),
                                                from_capsule: true,
                                                original_monitor: bar.monitor,
                                                original_hidden: bar.state.hidden,
                                                original_collapsed: bar.state.collapsed,
                                                click_count: e.click_count,
                                            });
                                            cx.notify();
                                        }),
                                    )
                                    .on_mouse_move(cx.listener(
                                        move |bar, event: &MouseMoveEvent, _, cx| {
                                            if !event.dragging() {
                                                bar.hover_note(id, cx);
                                            }
                                        },
                                    ))
                                    .child(
                                        div()
                                            .id(("open-note", i))
                                            .role(Role::Button)
                                            .aria_label(title.clone())
                                            .flex_1()
                                            .min_w_0()
                                            .h_full()
                                            .flex()
                                            .items_center()
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .truncate()
                                                    .child(title.clone()),
                                            )
                                            .on_click(cx.listener(
                                                move |bar, event: &ClickEvent, _, cx| {
                                                    if matches!(event, ClickEvent::Keyboard(_)) {
                                                        bar.suppress_hover(cx);
                                                        cx.defer(move |cx| {
                                                            open_note(id, false, true, cx)
                                                        });
                                                    }
                                                },
                                            )),
                                    )
                                    .child(
                                        div()
                                            .id(("toggle-visibility", i))
                                            .role(Role::Button)
                                            .aria_label(vis_hint)
                                            .size(px(20.))
                                            .rounded_full()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(if visible { accent } else { muted })
                                            .hover(move |d| d.bg(hover))
                                            .child(Icon::new(IconName::ChevronRight).size(px(12.)))
                                            .on_hover(cx.listener(
                                                move |bar, over: &bool, _, cx| {
                                                    if *over {
                                                        bar.show_hint(vis_hint, cx);
                                                    } else {
                                                        bar.clear_hint(Some(vis_hint), cx);
                                                    }
                                                },
                                            ))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .on_click(cx.listener(move |bar, _, _, cx| {
                                                cx.stop_propagation();
                                                bar.clear_hint(None, cx);
                                                cx.defer(move |cx| toggle_card_visibility(id, cx));
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id(("toggle-topmost", i))
                                            .role(Role::Button)
                                            .aria_label(pin_hint)
                                            .size(px(20.))
                                            .rounded_full()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(if topmost { accent } else { muted })
                                            .hover(move |d| d.bg(hover))
                                            .child(
                                                Icon::new(if topmost {
                                                    IconName::Pin
                                                } else {
                                                    IconName::PinOff
                                                })
                                                .size(px(12.)),
                                            )
                                            .on_hover(cx.listener(
                                                move |bar, over: &bool, _, cx| {
                                                    if *over {
                                                        bar.show_hint(pin_hint, cx);
                                                    } else {
                                                        bar.clear_hint(Some(pin_hint), cx);
                                                    }
                                                },
                                            ))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .on_click(cx.listener(move |bar, _, _, cx| {
                                                cx.stop_propagation();
                                                bar.clear_hint(None, cx);
                                                bar.toggle_note_topmost(id, cx);
                                            })),
                                    )
                                    .child(
                                        div()
                                            .id(("remove-note", i))
                                            .role(Role::Button)
                                            .aria_label(format!("{remove_hint} {title}"))
                                            .size(px(20.))
                                            .rounded_full()
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .text_color(muted)
                                            .hover(move |d| d.bg(hover))
                                            .child(Icon::new(IconName::Close).size(px(10.)))
                                            .on_hover(cx.listener(
                                                move |bar, over: &bool, _, cx| {
                                                    if *over {
                                                        bar.show_hint(remove_hint, cx);
                                                    } else {
                                                        bar.clear_hint(Some(remove_hint), cx);
                                                    }
                                                },
                                            ))
                                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                                cx.stop_propagation()
                                            })
                                            .on_click(cx.listener(move |bar, _, _, cx| {
                                                cx.stop_propagation();
                                                bar.clear_hint(None, cx);
                                                cx.defer(move |cx| remove_desktop_note(id, cx));
                                            })),
                                    )
                                    .when_some(
                                        edge_indicator(
                                            edge,
                                            dragging_bar,
                                            if selected {
                                                accent
                                            } else {
                                                accent.opacity(0.75)
                                            },
                                        ),
                                        |d, indicator| d.child(indicator),
                                    );
                            Some(pill_el)
                        }),
                )
            })
            .when_some(
                target.filter(|i| !collapsed && layout.visible(*i)),
                |d, index| {
                    let (x, y) = layout.item(index);
                    d.child(
                        pill()
                            .left(px(ox + x as f32))
                            .top(px(oy + y as f32))
                            .w(px(NOTE_PILL_WIDTH as f32))
                            .bg(accent)
                            .opacity(0.35),
                    )
                },
            )
            .on_children_prepainted(move |bounds, window, _| {
                let scale = window.scale_factor();
                let viewport = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
                let bounds: Vec<_> = bounds
                    .into_iter()
                    .map(|bounds| bounds.intersect(&viewport))
                    .filter(|bounds| !bounds.is_empty())
                    .map(|bounds| bounds.scale(scale))
                    .collect();
                if *hit_bounds.borrow() != bounds {
                    *hit_bounds.borrow_mut() = bounds.clone();
                    window.on_next_frame(move |window, cx| {
                        if let Err(error) = platform::host::set_window_region(window, &bounds) {
                            platform::startup_error(error.to_string(), cx).detach();
                        }
                    });
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{CapsuleBarState, DockEdge, Layout};
    #[test]
    fn release_always_docks() {
        for (x, y, edge) in [
            (150., 300., DockEdge::Left),
            (850., 300., DockEdge::Right),
            (500., 200., DockEdge::Top),
            (500., 450., DockEdge::Bottom),
        ] {
            assert_eq!(super::nearest(x, y, 1000., 600.).0, edge);
        }
    }

    #[test]
    fn scrolled_insertion_matches_visible_pills() {
        let mut l = Layout {
            first: 4,
            capacity: 2,
            width: super::NOTE_PILL_WIDTH,
            ..Default::default()
        };
        assert_eq!(l.item(4), (0, 40));
        assert_eq!(l.insertion(30., 48., 8), Some(4));
        assert_eq!(l.insertion(30., 76., 8), Some(5));
        assert!(!l.visible(3) && l.visible(5) && !l.visible(6));
        l.horizontal = true;
        l.width = super::master_width(8) + super::NOTE_PILL_STEP * 2;
        assert_eq!(l.item(4), (112, 0));
        assert_eq!(l.insertion(120., 16., 8), Some(4));
        assert_eq!(l.insertion(332., 16., 8), Some(5));
        assert_eq!(l.insertion(25., 16., 8), Some(8));
        assert_eq!(l.insertion(25., 58., 8), None);
    }

    #[test]
    fn insertion_follows_expansion_direction() {
        for up in [false, true] {
            let layout = Layout {
                x: 50,
                y: 20,
                master_x: 56,
                master_y: if up { 120 } else { 0 },
                up,
                ..Default::default()
            };
            let at = |dy: f32| {
                layout.insertion(
                    140.,
                    (layout.y + layout.master_y) as f32 + if up { 32. - dy } else { dy },
                    3,
                )
            };
            assert_eq!(at(16.), Some(3));
            assert_eq!(at(36.), Some(0));
            assert_eq!(at(76.), Some(1));
            assert_eq!(at(116.), Some(2));
            assert_eq!(at(148.), Some(3));
            assert_eq!(at(170.), None);
            assert_eq!(layout.insertion(49., 80., 3), None);
        }
    }

    #[test]
    fn empty_master_accepts_first_note() {
        assert_eq!(Layout::default().insertion(50., 16., 0), Some(0));
        assert_eq!(Layout::default().insertion(50., 48., 0), None);
    }

    #[test]
    fn existing_group_keeps_order_and_remembers_sizes() {
        let mut state: CapsuleBarState =
            serde_json::from_str(r#"{"edge":"top","offset_y":45,"note_ids":[5,2]}"#).unwrap();
        assert_eq!(state.note_ids, [5, 2]);
        assert_eq!(state.offset_y, 45);
        assert!(state.card_bounds.is_empty());
        assert!(state.not_topmost.is_empty());
        state.edge = DockEdge::Free;
        state.offset_x = 300;
        state.sizes.insert(5, (410, 320));
        state.not_topmost.insert(2);
        assert_eq!(
            serde_json::from_slice::<CapsuleBarState>(&serde_json::to_vec(&state).unwrap())
                .unwrap(),
            state
        );
    }

    #[test]
    fn preview_height_scales_within_bounds() {
        assert_eq!(super::preview_height(""), super::PREVIEW_MIN_HEIGHT);
        assert_eq!(super::preview_height("   \n  "), super::PREVIEW_MIN_HEIGHT);
        let short = super::preview_height("One short line");
        let medium = super::preview_height("line1\nline2\nline3\nline4\nline5");
        let long = super::preview_height(&"line\n".repeat(40));
        assert!(short >= super::PREVIEW_MIN_HEIGHT);
        assert!(medium > short);
        assert_eq!(long, super::PREVIEW_MAX_HEIGHT);
    }
}
