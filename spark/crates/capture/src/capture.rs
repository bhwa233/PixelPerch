use anyhow::{Context, Result, anyhow};
use image::RgbaImage;
use snow_capture::{
    CaptureOptions, CaptureRegion, CaptureSystem, CaptureTarget, MonitorLayout,
    ScreenshotBackendPreference,
};
use snow_ui_selector::{ElementRect, ElementRegionService, HitTestMode, Point, QueryControl};
use std::sync::{
    Arc, Condvar, Mutex,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl PixelRect {
    pub fn from_points(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        let left = x0.min(x1);
        let top = y0.min(y1);
        let right = x0.max(x1);
        let bottom = y0.max(y1);
        Self {
            x: left,
            y: top,
            width: (right - left).max(0) as u32,
            height: (bottom - top).max(0) as u32,
        }
    }

    pub fn right(self) -> i32 {
        self.x + self.width as i32
    }

    pub fn bottom(self) -> i32 {
        self.y + self.height as i32
    }

    pub fn clamp(self, max_w: u32, max_h: u32) -> Option<Self> {
        let left = self.x.clamp(0, max_w as i32);
        let top = self.y.clamp(0, max_h as i32);
        let right = self.right().clamp(0, max_w as i32);
        let bottom = self.bottom().clamp(0, max_h as i32);
        let width = (right - left).max(0) as u32;
        let height = (bottom - top).max(0) as u32;
        (width > 0 && height > 0).then_some(Self {
            x: left,
            y: top,
            width,
            height,
        })
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x && y >= self.y && x < self.right() && y < self.bottom()
    }
}

#[derive(Clone)]
pub struct CapturedDesktop {
    pub image: Arc<RgbaImage>,
    pub virtual_left: i32,
    pub virtual_top: i32,
    pub virtual_width: u32,
    pub virtual_height: u32,
    pub monitors: Vec<PixelRect>,
}

impl CapturedDesktop {
    /// Captures the full virtual desktop (all monitors, HDR tonemapped to sRGB via `snow-capture`).
    pub fn capture() -> Result<Self> {
        snow_ui_selector::enable_high_dpi_support();
        let system = CaptureSystem::for_screenshots(ScreenshotBackendPreference::DisplayAuto)
            .context("initialize snow-capture system")?;
        let layout: MonitorLayout = system
            .monitor_layout()
            .context("snapshot virtual desktop monitor layout")?;
        let region = CaptureRegion::new(
            layout.virtual_left,
            layout.virtual_top,
            layout.virtual_width,
            layout.virtual_height,
        )
        .context("build virtual desktop capture region")?;
        let mut session = system
            .open_session(CaptureTarget::Region(region), CaptureOptions::default())
            .context("open virtual desktop capture session")?;
        let frame = session.capture().context("capture virtual desktop frame")?;
        let rgba = RgbaImage::from_raw(
            frame.width(),
            frame.height(),
            frame.as_rgba_bytes().to_vec(),
        )
        .ok_or_else(|| anyhow!("captured frame dimensions do not match RGBA buffer length"))?;
        let monitors = layout
            .monitors
            .iter()
            .map(|m| PixelRect {
                x: m.x - layout.virtual_left,
                y: m.y - layout.virtual_top,
                width: m.width,
                height: m.height,
            })
            .collect();
        Ok(Self {
            image: Arc::new(rgba),
            virtual_left: layout.virtual_left,
            virtual_top: layout.virtual_top,
            virtual_width: layout.virtual_width,
            virtual_height: layout.virtual_height,
            monitors,
        })
    }

    /// Crops a rectangle in desktop-relative coordinates (`0..virtual_width`, `0..virtual_height`).
    pub fn crop(&self, rect: PixelRect) -> Result<RgbaImage> {
        let rect = rect
            .clamp(self.virtual_width, self.virtual_height)
            .ok_or_else(|| anyhow!("selection rectangle is empty"))?;
        let src = self.image.as_raw();
        let src_stride = self.image.width() as usize * 4;
        let dst_stride = rect.width as usize * 4;
        let mut out = vec![0u8; dst_stride * rect.height as usize];
        for row in 0..rect.height as usize {
            let src_off = (rect.y as usize + row) * src_stride + rect.x as usize * 4;
            let dst_off = row * dst_stride;
            out[dst_off..dst_off + dst_stride].copy_from_slice(&src[src_off..src_off + dst_stride]);
        }
        RgbaImage::from_raw(rect.width, rect.height, out)
            .ok_or_else(|| anyhow!("failed to build cropped RGBA image"))
    }

    pub fn pixel_at(&self, x: i32, y: i32) -> Option<[u8; 4]> {
        if x < 0 || y < 0 || x as u32 >= self.image.width() || y as u32 >= self.image.height() {
            return None;
        }
        Some(self.image.get_pixel(x as u32, y as u32).0)
    }

    pub fn monitor_containing(&self, x: i32, y: i32) -> PixelRect {
        self.monitors
            .iter()
            .copied()
            .find(|m| m.contains(x, y))
            .unwrap_or(PixelRect {
                x: 0,
                y: 0,
                width: self.virtual_width,
                height: self.virtual_height,
            })
    }
}

struct HoverShared {
    pending: Mutex<Option<(i32, i32)>>,
    wake: Condvar,
    latest_path: Mutex<Vec<PixelRect>>,
    generation: AtomicU64,
    shutdown: AtomicBool,
}

/// Runs `snow-ui-selector`'s COM-bound `ElementRegionService` on a dedicated background thread.
pub struct HoverRegionWorker {
    shared: Arc<HoverShared>,
}

impl HoverRegionWorker {
    /// Starts the worker and snapshots UIA windows before the capture overlay appears.
    pub fn start(
        virtual_left: i32,
        virtual_top: i32,
        virtual_width: u32,
        virtual_height: u32,
    ) -> Self {
        let shared = Arc::new(HoverShared {
            pending: Mutex::new(None),
            wake: Condvar::new(),
            latest_path: Mutex::new(Vec::new()),
            generation: AtomicU64::new(0),
            shutdown: AtomicBool::new(false),
        });
        let worker_shared = Arc::clone(&shared);
        let (ready_tx, ready_rx) = std::sync::mpsc::sync_channel::<()>(1);
        std::thread::Builder::new()
            .name("pane-capture-uia".into())
            .spawn(move || {
                let mut service = ElementRegionService::new().ok();
                let _ = ready_tx.send(());
                let Some(service) = service.as_mut() else {
                    return;
                };
                loop {
                    let point = {
                        let mut guard = worker_shared.pending.lock().unwrap();
                        while guard.is_none() && !worker_shared.shutdown.load(Ordering::Acquire) {
                            guard = worker_shared.wake.wait(guard).unwrap();
                        }
                        if worker_shared.shutdown.load(Ordering::Acquire) {
                            return;
                        }
                        guard.take()
                    };
                    let Some((vx, vy)) = point else {
                        continue;
                    };
                    let gen_at_start = worker_shared.generation.load(Ordering::Acquire);
                    let cancel = || {
                        worker_shared.shutdown.load(Ordering::Acquire)
                            || worker_shared.generation.load(Ordering::Acquire) != gen_at_start
                    };
                    let control = QueryControl::foreground_with_cancellation(&cancel);
                    let mut progress_rects: Vec<PixelRect> = Vec::new();
                    let query = service.query(
                        Point {
                            x: vx,
                            y: vy,
                            display_id: 0,
                            window_id: None,
                        },
                        HitTestMode::UiElement,
                        &control,
                        &mut |partial: &[ElementRect]| {
                            progress_rects = convert_rects(
                                partial,
                                virtual_left,
                                virtual_top,
                                virtual_width,
                                virtual_height,
                            );
                        },
                    );
                    if cancel() {
                        continue;
                    }
                    let rects = match query {
                        Ok(result) => result
                            .path
                            .map(|path| {
                                convert_rects(
                                    &path,
                                    virtual_left,
                                    virtual_top,
                                    virtual_width,
                                    virtual_height,
                                )
                            })
                            .unwrap_or(progress_rects),
                        Err(_) => Vec::new(),
                    };
                    *worker_shared.latest_path.lock().unwrap() = rects;
                }
            })
            .ok();
        // Wait briefly so ElementRegionService snapshots the pre-overlay desktop window tree.
        let _ = ready_rx.recv();
        Self { shared }
    }

    pub fn query_virtual_point(&self, vx: i32, vy: i32) {
        self.shared.generation.fetch_add(1, Ordering::Release);
        *self.shared.pending.lock().unwrap() = Some((vx, vy));
        self.shared.wake.notify_one();
    }

    pub fn latest_path(&self) -> Vec<PixelRect> {
        self.shared.latest_path.lock().unwrap().clone()
    }
}

impl Drop for HoverRegionWorker {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.generation.fetch_add(1, Ordering::Release);
        self.shared.wake.notify_one();
    }
}

fn convert_rects(
    rects: &[ElementRect],
    virtual_left: i32,
    virtual_top: i32,
    virtual_width: u32,
    virtual_height: u32,
) -> Vec<PixelRect> {
    let mut out = Vec::with_capacity(rects.len());
    for rect in rects {
        let candidate = PixelRect {
            x: rect.left() - virtual_left,
            y: rect.top() - virtual_top,
            width: rect.width().max(0) as u32,
            height: rect.height().max(0) as u32,
        };
        if let Some(clamped) = candidate.clamp(virtual_width, virtual_height)
            && !out.contains(&clamped)
        {
            out.push(clamped);
        }
    }
    // Order from deepest/smallest UI control (index 0) up to largest parent window so
    // scrolling up consistently expands to higher-level containing regions.
    out.sort_by_key(|r| u64::from(r.width) * u64::from(r.height));
    out
}
