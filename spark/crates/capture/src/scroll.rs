use anyhow::{Context, Result, anyhow};
use image::RgbaImage;
use snow_capture::{
    CaptureOptions, CaptureRegion, CaptureSystem, CaptureTarget, ScreenshotBackendPreference,
};
use snow_stitch_images::{Frame, PixelFormat, StitchBranch, StitchOptions, Stitcher};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread::JoinHandle,
    time::Duration,
};

use crate::window_win32;

#[derive(Clone, Debug, Default)]
pub struct ScrollStatus {
    pub width: u32,
    pub height: u32,
    pub frames: u32,
    pub auto_scroll: bool,
    pub reached_end: bool,
    pub error: Option<String>,
}

/// Captures and stitches a scrolling region using `snow-capture` + `snow-stitch-images`.
pub struct ScrollSession {
    stop: Arc<AtomicBool>,
    auto_scroll: Arc<AtomicBool>,
    status: Arc<Mutex<ScrollStatus>>,
    worker: Option<JoinHandle<Result<RgbaImage>>>,
}

impl ScrollSession {
    pub fn start(region: CaptureRegion, max_side: u32, max_pixels: u64) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let auto_scroll = Arc::new(AtomicBool::new(true));
        let status = Arc::new(Mutex::new(ScrollStatus {
            width: region.width,
            height: region.height,
            frames: 0,
            auto_scroll: true,
            reached_end: false,
            error: None,
        }));

        let worker_stop = Arc::clone(&stop);
        let worker_auto = Arc::clone(&auto_scroll);
        let worker_status = Arc::clone(&status);

        // Enforce host max_side/max_pixels contract from spark233 (`screenshots.rs`).
        let effective_max_pixels =
            max_pixels.min(u64::from(region.width).saturating_mul(u64::from(max_side)));

        let worker = std::thread::Builder::new()
            .name("pane-capture-scroll".into())
            .spawn(move || -> Result<RgbaImage> {
                let system =
                    CaptureSystem::for_screenshots(ScreenshotBackendPreference::DisplayAuto)
                        .context("init scroll capture system")?;
                let mut capture = system
                    .open_session(CaptureTarget::Region(region), CaptureOptions::default())
                    .context("open scroll capture session")?;
                let mut stitcher =
                    Stitcher::new_with_pixel_limit(StitchOptions::default(), effective_max_pixels)
                        .map_err(|e| anyhow!("init stitcher: {e}"))?;

                let center_x = region.x + (region.width as i32) / 2;
                let center_y = region.y + (region.height as i32) / 2;

                // Capture initial frame
                let first = capture.capture().context("capture initial scroll frame")?;
                let first_frame = Frame::new(
                    first.width(),
                    first.height(),
                    PixelFormat::Rgba8,
                    first.as_rgba_bytes().to_vec(),
                )
                .map_err(|e| anyhow!("initial stitch frame: {e}"))?;
                let _ = stitcher
                    .push(first_frame)
                    .map_err(|e| anyhow!("push initial stitch frame: {e}"))?;
                update_status(
                    &worker_status,
                    &stitcher,
                    1,
                    worker_auto.load(Ordering::Acquire),
                    false,
                    None,
                );

                let mut frames = 1u32;
                let mut stagnant = 0u32;

                while !worker_stop.load(Ordering::Acquire) {
                    let is_auto = worker_auto.load(Ordering::Acquire);
                    if is_auto {
                        // Standard Windows wheel notch (-120 * 3 = -360) downward.
                        window_win32::send_wheel_scroll(center_x, center_y, -360);
                        std::thread::sleep(Duration::from_millis(180));
                    } else {
                        std::thread::sleep(Duration::from_millis(120));
                    }
                    if worker_stop.load(Ordering::Acquire) {
                        break;
                    }
                    let captured = match capture.capture() {
                        Ok(frame) => frame,
                        Err(err) => {
                            update_status(
                                &worker_status,
                                &stitcher,
                                frames,
                                is_auto,
                                false,
                                Some(err.to_string()),
                            );
                            continue;
                        }
                    };
                    let stitch_frame = match Frame::new(
                        captured.width(),
                        captured.height(),
                        PixelFormat::Rgba8,
                        captured.as_rgba_bytes().to_vec(),
                    ) {
                        Ok(f) => f,
                        Err(_) => continue,
                    };
                    match stitcher.push(stitch_frame) {
                        Ok(Some(decision)) => {
                            if matches!(
                                decision.branch,
                                StitchBranch::Append | StitchBranch::Prepend
                            ) {
                                frames = frames.saturating_add(1);
                                stagnant = 0;
                            } else {
                                stagnant = stagnant.saturating_add(1);
                            }
                        }
                        Ok(None) => {
                            stagnant = stagnant.saturating_add(1);
                        }
                        Err(snow_stitch_images::StitchError::OutputTooLarge { .. }) => {
                            worker_auto.store(false, Ordering::Release);
                            update_status(
                                &worker_status,
                                &stitcher,
                                frames,
                                false,
                                true,
                                Some("已达到最大允许截图高度".into()),
                            );
                            continue;
                        }
                        Err(_) => {
                            stagnant = stagnant.saturating_add(1);
                        }
                    }

                    let (cur_w, cur_h) = stitcher
                        .image_dimensions()
                        .unwrap_or((region.width, region.height));
                    let hit_side_limit = cur_h >= max_side || cur_w >= max_side;
                    // Auto-pause auto-scroll after 4 consecutive no-movement frames (~720ms)
                    // so the user knows the page reached the end and can finish or scroll manually.
                    let reached_end = hit_side_limit || (is_auto && stagnant >= 4);
                    if reached_end && is_auto {
                        worker_auto.store(false, Ordering::Release);
                    }
                    update_status(
                        &worker_status,
                        &stitcher,
                        frames,
                        worker_auto.load(Ordering::Acquire),
                        reached_end,
                        None,
                    );
                }

                let stitched = stitcher
                    .image()
                    .ok_or_else(|| anyhow!("scroll stitcher produced no image"))?;
                let (w, h) = (stitched.width(), stitched.height());
                let rgba = RgbaImage::from_raw(w, h, stitched.into_pixels())
                    .ok_or_else(|| anyhow!("failed to build stitched RgbaImage"))?;
                Ok(rgba)
            })
            .context("spawn scroll stitch worker")?;

        Ok(Self {
            stop,
            auto_scroll,
            status,
            worker: Some(worker),
        })
    }

    pub fn status(&self) -> ScrollStatus {
        self.status.lock().unwrap().clone()
    }

    pub fn toggle_auto_scroll(&self) {
        let next = !self.auto_scroll.load(Ordering::Acquire);
        self.auto_scroll.store(next, Ordering::Release);
        let mut status = self.status.lock().unwrap();
        status.auto_scroll = next;
        if next {
            status.reached_end = false;
        }
    }

    pub fn finish(mut self) -> Result<RgbaImage> {
        self.stop.store(true, Ordering::Release);
        match self.worker.take() {
            Some(handle) => handle
                .join()
                .map_err(|_| anyhow!("scroll stitch worker panicked"))?,
            None => Err(anyhow!("scroll session already finished")),
        }
    }

    pub fn cancel(mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for ScrollSession {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
    }
}

fn update_status(
    slot: &Mutex<ScrollStatus>,
    stitcher: &Stitcher,
    frames: u32,
    auto_scroll: bool,
    reached_end: bool,
    error: Option<String>,
) {
    let (width, height) = stitcher.image_dimensions().unwrap_or((0, 0));
    let mut guard = slot.lock().unwrap();
    guard.width = width;
    guard.height = height;
    guard.frames = frames;
    guard.auto_scroll = auto_scroll;
    guard.reached_end = reached_end;
    guard.error = error;
}
