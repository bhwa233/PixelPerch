use anyhow::{Result, anyhow};
use gpui::{prelude::*, *};
use image::{ImageFormat, RgbaImage};
use snow_capture::CaptureRegion;
use snow_draw_gpui::{
    CanvasDocument, CanvasEvent, CanvasPresentation, CanvasRect, CanvasView, CanvasViewOptions,
    GpuExportFormat, GpuExportJob, SourceImage, engine as draw,
};
use std::{
    task::Poll,
    time::{Duration, Instant},
};
use windows::Win32::Foundation::HWND;

use crate::{
    capture::{CapturedDesktop, HoverRegionWorker, PixelRect},
    magnifier, qr,
    scroll::ScrollSession,
    session::{
        ClipboardBlock, EditPinInput, PinBounds, SessionConfig, copy_image_to_clipboard,
        copy_text_to_clipboard, encode_pin_document, encode_png, write_atomic,
    },
    window_win32,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum AppMode {
    Selecting,
    Editing,
    Scrolling,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ResizeEdge {
    North,
    South,
    East,
    West,
    NorthWest,
    NorthEast,
    SouthWest,
    SouthEast,
}

struct DragSelection {
    anchor_px: (i32, i32),
    current_px: (i32, i32),
    moved: bool,
}

struct ResizeState {
    edge: ResizeEdge,
    start_px: (i32, i32),
    initial: PixelRect,
}

const COLOR_SWATCHES: &[(u32, [u8; 4])] = &[
    (0xef4444, [0xef, 0x44, 0x44, 0xff]),
    (0xf97316, [0xf9, 0x73, 0x16, 0xff]),
    (0xeab308, [0xea, 0xb3, 0x08, 0xff]),
    (0x22c55e, [0x22, 0xc5, 0x5e, 0xff]),
    (0x06b6d4, [0x06, 0xb6, 0xd4, 0xff]),
    (0x3b82f6, [0x3b, 0x82, 0xf6, 0xff]),
    (0xa855f7, [0xa8, 0x55, 0xf7, 0xff]),
    (0xf8fafc, [0xf8, 0xfa, 0xfc, 0xff]),
    (0x0f172a, [0x0f, 0x17, 0x2a, 0xff]),
];

const WIDTH_PRESETS: &[f64] = &[2.0, 4.0, 6.0, 10.0];

pub enum StartupSource {
    Desktop {
        desktop: CapturedDesktop,
        hover: HoverRegionWorker,
    },
    EditPin(Box<EditPinInput>),
}

pub struct CaptureApp {
    config: SessionConfig,
    mode: AppMode,
    standalone_image: bool,
    hwnd: Option<HWND>,
    desktop: Option<CapturedDesktop>,
    hover: Option<HoverRegionWorker>,
    hover_path: Vec<PixelRect>,
    hover_depth: usize,
    cursor_logical: Option<Point<Pixels>>,
    cursor_px: Option<(i32, i32)>,
    drag: Option<DragSelection>,
    resize: Option<ResizeState>,
    selection: Option<PixelRect>,
    image_origin: [f64; 2],
    image_size: [u32; 2],
    last_camera_key: Option<(u32, u32, u32)>,
    standalone_source: Option<RgbaImage>,
    edit_bounds: Option<PinBounds>,
    canvas: Entity<CanvasView>,
    focus: FocusHandle,
    scroll: Option<ScrollSession>,
    qr_results: Option<Vec<String>>,
    toast: Option<(SharedString, Instant)>,
    error: Option<SharedString>,
    busy: bool,
    pin_attempt: u32,
    _subscriptions: Vec<Subscription>,
    _watchers: Vec<Task<()>>,
    export_task: Option<Task<()>>,
}

impl CaptureApp {
    pub fn new(
        config: SessionConfig,
        startup: StartupSource,
        hwnd: Option<HWND>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);

        let (
            mode,
            standalone_image,
            desktop,
            hover,
            document,
            selection,
            image_origin,
            image_size,
            standalone_source,
            edit_bounds,
        ) = match startup {
            StartupSource::Desktop { desktop, hover } => {
                let mut document = CanvasDocument::default();
                let source = SourceImage::new((*desktop.image).clone())
                    .expect("valid captured desktop image");
                document.set_background(Some(source));
                let size = [desktop.virtual_width, desktop.virtual_height];
                (
                    AppMode::Selecting,
                    false,
                    Some(desktop),
                    Some(hover),
                    document,
                    None,
                    [0.0, 0.0],
                    size,
                    None,
                    None,
                )
            }
            StartupSource::EditPin(input) => {
                let input = *input;
                let rect = PixelRect {
                    x: 0,
                    y: 0,
                    width: input.width,
                    height: input.height,
                };
                (
                    AppMode::Editing,
                    true,
                    None,
                    None,
                    input.document,
                    Some(rect),
                    input.origin,
                    [input.width, input.height],
                    Some(input.source_rgba),
                    input.bounds,
                )
            }
        };

        let canvas =
            cx.new(|cx| CanvasView::new(document, window, cx).expect("create snow-draw canvas"));
        if mode != AppMode::Editing || !standalone_image {
            canvas.update(cx, |view, cx| {
                let mut options = view.options().clone();
                options.interaction_enabled = mode == AppMode::Editing;
                options.wheel_zoom_enabled = standalone_image;
                let _ = view.set_options(options, window, cx);
            });
        }

        let canvas_sub =
            cx.subscribe_in(&canvas, window, |this, _, event, window, cx| match event {
                CanvasEvent::Error(error) => {
                    this.error = Some(error.clone());
                    cx.notify();
                }
                CanvasEvent::UnhandledDoubleClick { position } => {
                    if this.mode == AppMode::Editing {
                        let inside = this.standalone_image || {
                            let px_pos = this.logical_to_px(*position, window);
                            this.selection
                                .is_some_and(|rect| rect.contains(px_pos.0, px_pos.1))
                        };
                        if inside {
                            if this.config.edit_pin {
                                this.action_pin(window, cx);
                            } else {
                                this.action_copy(window, cx);
                            }
                        }
                    }
                }
                _ => cx.notify(),
            });

        // Poll host cancel requests (matching spark233's 100ms interval) and refresh UIA / scroll status.
        let watcher = cx.spawn_in(window, async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(50))
                    .await;
                let keep_going = this.update_in(cx, |this, _window, cx| {
                    if this.config.cancel_requested() {
                        crate::resident::finish(cx);
                        return false;
                    }
                    let mut changed = false;
                    if this.mode == AppMode::Selecting
                        && let Some(hover) = &this.hover
                    {
                        let path = hover.latest_path();
                        if path != this.hover_path {
                            this.hover_path = path;
                            this.hover_depth = this
                                .hover_depth
                                .min(this.hover_path.len().saturating_sub(1));
                            changed = true;
                        }
                    }
                    if this.mode == AppMode::Scrolling {
                        changed = true;
                    }
                    if let Some((_, expires)) = &this.toast
                        && Instant::now() >= *expires
                    {
                        this.toast = None;
                        changed = true;
                    }
                    if changed {
                        cx.notify();
                    }
                    true
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        });

        Self {
            config,
            mode,
            standalone_image,
            hwnd,
            desktop,
            hover,
            hover_path: Vec::new(),
            hover_depth: 0,
            cursor_logical: None,
            cursor_px: None,
            drag: None,
            resize: None,
            selection,
            image_origin,
            image_size,
            last_camera_key: None,
            standalone_source,
            edit_bounds,
            canvas,
            focus,
            scroll: None,
            qr_results: None,
            toast: None,
            error: None,
            busy: false,
            pin_attempt: 0,
            _subscriptions: vec![canvas_sub],
            _watchers: vec![watcher],
            export_task: None,
        }
    }

    fn sync_overlay_camera(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.standalone_image {
            return;
        }
        let viewport = window.viewport_size();
        let scale = window.scale_factor();
        let vw = f32::from(viewport.width).round().max(1.0) as u32;
        let vh = f32::from(viewport.height).round().max(1.0) as u32;
        let key = (vw, vh, scale.to_bits());
        if self.last_camera_key == Some(key) {
            return;
        }
        self.last_camera_key = Some(key);

        let Some(desktop) = &self.desktop else {
            return;
        };
        // Lock canvas camera 1:1 to virtual desktop physical pixels so (0, 0) maps to the
        // window top-left with zero zoom padding or coordinate offset.
        let camera = draw::Camera {
            center: draw::Point::new(
                f64::from(desktop.virtual_width) / 2.0,
                f64::from(desktop.virtual_height) / 2.0,
            ),
            zoom: 1.0 / f64::from(scale),
        };
        self.canvas.update(cx, |canvas, cx| {
            canvas.command(
                |engine, viewport_id| {
                    engine.set_viewport_camera(viewport_id, camera)?;
                    Ok(draw::MutationResult {
                        changed_viewports: vec![viewport_id],
                    })
                },
                window,
                cx,
            );
        });
    }

    fn show_toast(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.toast = Some((text.into(), Instant::now() + Duration::from_secs(2)));
        cx.notify();
    }

    fn logical_to_px(&self, pos: Point<Pixels>, window: &Window) -> (i32, i32) {
        let scale = window.scale_factor();
        let x = (f32::from(pos.x) * scale).round() as i32;
        let y = (f32::from(pos.y) * scale).round() as i32;
        if let Some(desktop) = &self.desktop {
            (
                x.clamp(0, desktop.virtual_width.saturating_sub(1) as i32),
                y.clamp(0, desktop.virtual_height.saturating_sub(1) as i32),
            )
        } else {
            (x.max(0), y.max(0))
        }
    }

    fn hovered_rect(&self) -> Option<PixelRect> {
        let monitor = self
            .desktop
            .as_ref()
            .zip(self.cursor_px)
            .map(|(desktop, (cx_px, cy_px))| desktop.monitor_containing(cx_px, cy_px));
        if !self.hover_path.is_empty() {
            let max_idx = if monitor.is_some_and(|m| self.hover_path.last().copied() != Some(m)) {
                self.hover_path.len()
            } else {
                self.hover_path.len() - 1
            };
            let idx = self.hover_depth.min(max_idx);
            if idx < self.hover_path.len() {
                return Some(self.hover_path[idx]);
            }
            return monitor;
        }
        monitor
    }

    fn hover_level_count(&self) -> usize {
        let monitor = self
            .desktop
            .as_ref()
            .zip(self.cursor_px)
            .map(|(desktop, (cx_px, cy_px))| desktop.monitor_containing(cx_px, cy_px));
        let extra =
            usize::from(monitor.is_some_and(|m| self.hover_path.last().copied() != Some(m)));
        self.hover_path.len() + extra
    }

    fn active_selection(&self) -> Option<PixelRect> {
        match self.mode {
            AppMode::Selecting => {
                if let Some(drag) = &self.drag
                    && drag.moved
                {
                    let rect = PixelRect::from_points(
                        drag.anchor_px.0,
                        drag.anchor_px.1,
                        drag.current_px.0,
                        drag.current_px.1,
                    );
                    if rect.width > 0 && rect.height > 0 {
                        return Some(rect);
                    }
                }
                self.hovered_rect()
            }
            AppMode::Editing | AppMode::Scrolling => self.selection,
        }
    }

    fn sync_canvas_options(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let clip = if !self.standalone_image {
            self.selection.and_then(|r| {
                CanvasRect::new(
                    f64::from(r.x),
                    f64::from(r.y),
                    f64::from(r.width),
                    f64::from(r.height),
                )
                .ok()
            })
        } else {
            None
        };
        let interactive = self.mode == AppMode::Editing;
        let wheel_zoom = self.standalone_image;
        self.canvas.update(cx, |canvas, cx| {
            let mut options = CanvasViewOptions {
                presentation: CanvasPresentation {
                    content_clip: clip,
                    watermark_area: clip,
                    spotlight_area: clip,
                    ..Default::default()
                },
                interaction_enabled: interactive,
                wheel_zoom_enabled: wheel_zoom,
                text_editing_bounds: clip,
                ..canvas.options().clone()
            };
            if self.standalone_image {
                options.presentation = CanvasPresentation::default();
                options.text_editing_bounds = None;
            }
            let _ = canvas.set_options(options, window, cx);
        });
    }

    fn enter_editing(&mut self, rect: PixelRect, window: &mut Window, cx: &mut Context<Self>) {
        self.selection = Some(rect);
        self.mode = AppMode::Editing;
        self.drag = None;
        self.sync_canvas_options(window, cx);
        cx.notify();
    }

    fn set_tool(&mut self, tool: draw::ActiveTool, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas
            .update(cx, |canvas, cx| canvas.set_tool(tool, window, cx));
        cx.notify();
    }

    fn set_filter_type(
        &mut self,
        filter_type: draw::CanvasFilterType,
        tool: draw::ActiveTool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.canvas.update(cx, |canvas, cx| {
            let mut filter = canvas
                .document()
                .engine()
                .viewport_style_toolbar_state(canvas.session().viewport())
                .map(|s| s.filter_style)
                .unwrap_or_default();
            filter.filter_type = filter_type;
            canvas.command(
                |engine, viewport| {
                    engine.set_viewport_filter_style(
                        viewport,
                        filter,
                        draw::FILTER_STYLE_PROPERTY_ALL,
                    )
                },
                window,
                cx,
            );
            canvas.set_tool(tool, window, cx);
        });
        cx.notify();
    }

    fn active_tool(&self, cx: &Context<Self>) -> draw::ActiveTool {
        self.canvas
            .read(cx)
            .document()
            .engine()
            .viewport_active_tool(self.canvas.read(cx).session().viewport())
            .unwrap_or(draw::ActiveTool::Select)
    }

    fn current_shape_kind(&self, cx: &Context<Self>) -> draw::ShapeKind {
        match self.active_tool(cx) {
            draw::ActiveTool::Arrow => draw::ShapeKind::Arrow,
            draw::ActiveTool::Line => draw::ShapeKind::Line,
            draw::ActiveTool::FreeDraw => draw::ShapeKind::FreeDraw,
            draw::ActiveTool::RectangleHighlight => draw::ShapeKind::RectangleHighlight,
            draw::ActiveTool::PenHighlight => draw::ShapeKind::PenHighlight,
            draw::ActiveTool::Spotlight => draw::ShapeKind::Spotlight,
            draw::ActiveTool::SpeechBubble => draw::ShapeKind::SpeechBubble,
            _ => draw::ShapeKind::Rectangle,
        }
    }

    fn apply_color(&mut self, rgba_bytes: [u8; 4], window: &mut Window, cx: &mut Context<Self>) {
        let color = draw::ColorRgba8 {
            r: rgba_bytes[0],
            g: rgba_bytes[1],
            b: rgba_bytes[2],
            a: rgba_bytes[3],
        };
        let active = self.active_tool(cx);
        let kind = self.current_shape_kind(cx);
        self.canvas.update(cx, |canvas, cx| {
            if active == draw::ActiveTool::Text {
                let Ok(toolbar) = canvas
                    .document()
                    .engine()
                    .viewport_style_toolbar_state(canvas.session().viewport())
                else {
                    return;
                };
                let mut text_style = toolbar.text_style;
                text_style.color = color;
                let _ = canvas.set_active_text_style(text_style, window, cx);
                return;
            }
            let Ok(toolbar) = canvas
                .document()
                .engine()
                .viewport_style_toolbar_state(canvas.session().viewport())
            else {
                return;
            };
            let mut style = toolbar.shape_style;
            style.stroke = color;
            style.fill = draw::ColorRgba8 {
                a: if matches!(
                    active,
                    draw::ActiveTool::RectangleHighlight | draw::ActiveTool::PenHighlight
                ) {
                    96
                } else {
                    style.fill.a
                },
                ..color
            };
            canvas.command(
                |engine, viewport| {
                    engine.set_viewport_shape_style_patch(
                        viewport,
                        draw::ShapeStylePatch {
                            kind,
                            style,
                            properties: snow_draw_engine_editor::SHAPE_STYLE_PROPERTY_STROKE
                                | snow_draw_engine_editor::SHAPE_STYLE_PROPERTY_FILL,
                        },
                    )
                },
                window,
                cx,
            );
        });
        cx.notify();
    }

    fn apply_stroke_width(&mut self, width: f64, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.active_tool(cx);
        let kind = self.current_shape_kind(cx);
        self.canvas.update(cx, |canvas, cx| {
            if active == draw::ActiveTool::Text {
                let Ok(toolbar) = canvas
                    .document()
                    .engine()
                    .viewport_style_toolbar_state(canvas.session().viewport())
                else {
                    return;
                };
                let mut text_style = toolbar.text_style;
                text_style.font_size = match width as u32 {
                    0..=2 => 16.0,
                    3..=4 => 22.0,
                    5..=6 => 28.0,
                    _ => 36.0,
                };
                let _ = canvas.set_active_text_style(text_style, window, cx);
                return;
            }
            let Ok(toolbar) = canvas
                .document()
                .engine()
                .viewport_style_toolbar_state(canvas.session().viewport())
            else {
                return;
            };
            let mut style = toolbar.shape_style;
            style.stroke_width = width;
            canvas.command(
                |engine, viewport| {
                    engine.set_viewport_shape_style_patch(
                        viewport,
                        draw::ShapeStylePatch {
                            kind,
                            style,
                            properties: snow_draw_engine_editor::SHAPE_STYLE_PROPERTY_STROKE_WIDTH,
                        },
                    )
                },
                window,
                cx,
            );
        });
        cx.notify();
    }

    fn cycle_shape_variant(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.update(cx, |canvas, cx| {
            let Ok(toolbar) = canvas
                .document()
                .engine()
                .viewport_style_toolbar_state(canvas.session().viewport())
            else {
                return;
            };
            let mut style = toolbar.shape_style;
            style.shape = match style.shape {
                draw::HighlightShape::Rectangle => draw::HighlightShape::Ellipse,
                draw::HighlightShape::Ellipse => draw::HighlightShape::Diamond,
                _ => draw::HighlightShape::Rectangle,
            };
            canvas.command(
                |engine, viewport| {
                    engine.set_viewport_shape_style_patch(
                        viewport,
                        draw::ShapeStylePatch {
                            kind: draw::ShapeKind::Rectangle,
                            style,
                            properties: snow_draw_engine_editor::SHAPE_STYLE_PROPERTY_SHAPE,
                        },
                    )
                },
                window,
                cx,
            );
        });
        cx.notify();
    }

    fn cycle_fill_style(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.canvas.update(cx, |canvas, cx| {
            let Ok(toolbar) = canvas
                .document()
                .engine()
                .viewport_style_toolbar_state(canvas.session().viewport())
            else {
                return;
            };
            let mut style = toolbar.shape_style;
            style.fill_style = match style.fill_style {
                draw::FillStyle::Border => draw::FillStyle::Solid,
                _ => draw::FillStyle::Border,
            };
            canvas.command(
                |engine, viewport| {
                    engine.set_viewport_shape_style_patch(
                        viewport,
                        draw::ShapeStylePatch {
                            kind: draw::ShapeKind::Rectangle,
                            style,
                            properties: snow_draw_engine_editor::SHAPE_STYLE_PROPERTY_FILL_STYLE,
                        },
                    )
                },
                window,
                cx,
            );
        });
        cx.notify();
    }

    fn export_region_spec(&self) -> Result<(CanvasRect, [u32; 2], [f64; 2])> {
        if self.standalone_image {
            let [w, h] = self.image_size;
            let [ox, oy] = self.image_origin;
            let region =
                CanvasRect::new(ox, oy, f64::from(w), f64::from(h)).map_err(|e| anyhow!("{e}"))?;
            Ok((region, [w, h], [ox, oy]))
        } else {
            let rect = self
                .selection
                .ok_or_else(|| anyhow!("no capture region selected"))?;
            let region = CanvasRect::new(
                f64::from(rect.x),
                f64::from(rect.y),
                f64::from(rect.width),
                f64::from(rect.height),
            )
            .map_err(|e| anyhow!("{e}"))?;
            Ok((
                region,
                [rect.width, rect.height],
                [f64::from(rect.x), f64::from(rect.y)],
            ))
        }
    }

    fn extract_pristine_source(&self) -> Result<RgbaImage> {
        if let Some(src) = &self.standalone_source {
            return Ok(src.clone());
        }
        let desktop = self
            .desktop
            .as_ref()
            .ok_or_else(|| anyhow!("missing captured desktop"))?;
        let rect = self
            .selection
            .ok_or_else(|| anyhow!("no selection rectangle"))?;
        desktop.crop(rect)
    }

    fn pin_bounds(&self) -> Option<PinBounds> {
        if let Some(bounds) = self.edit_bounds {
            return Some(bounds);
        }
        let (desktop, rect) = (self.desktop.as_ref()?, self.selection?);
        Some(PinBounds {
            x: desktop.virtual_left + rect.x,
            y: desktop.virtual_top + rect.y,
            width: rect.width as i32,
            height: rect.height as i32,
        })
    }

    fn commit_active_text(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let active = self.active_tool(cx);
        self.canvas
            .update(cx, |canvas, cx| canvas.set_tool(active, window, cx));
    }

    fn begin_export(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<(CanvasRect, [u32; 2])> {
        if self.busy {
            return None;
        }
        self.commit_active_text(window, cx);
        let spec = match self.export_region_spec() {
            Ok(spec) => spec,
            Err(err) => {
                self.error = Some(err.to_string().into());
                cx.notify();
                return None;
            }
        };
        let (region, [w, h], _) = spec;
        if w > self.config.max_side
            || h > self.config.max_side
            || u64::from(w) * u64::from(h) > self.config.max_pixels
        {
            self.error = Some("截图尺寸超过允许上限".into());
            cx.notify();
            return None;
        }
        self.busy = true;
        self.error = None;
        cx.notify();

        Some((region, [w, h]))
    }

    async fn poll_export<T: Send + 'static>(
        mut job: GpuExportJob<T>,
        executor: &BackgroundExecutor,
    ) -> Result<T> {
        loop {
            if let Poll::Ready(res) = job.poll() {
                return res.map_err(|e| anyhow!("GPU export failed: {e}"));
            }
            executor.timer(Duration::from_millis(2)).await;
        }
    }

    fn export_png_async(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        on_done: impl FnOnce(&mut Self, Result<(Vec<u8>, u32, u32)>, &mut Window, &mut Context<Self>)
        + 'static,
    ) {
        let Some((region, [w, h])) = self.begin_export(window, cx) else {
            return;
        };
        let snapshot = self
            .canvas
            .read(cx)
            .snapshot()
            .and_then(|s| s.with_presentation(CanvasPresentation::default()))
            .and_then(|s| s.with_region(region, [w, h]));
        let smart = self.canvas.read(cx).smart_erase_snapshot();
        let service = window.gpu_service();

        self.export_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result: Result<(Vec<u8>, u32, u32)> = async {
                let service = service.map_err(|e| anyhow!("GPU service unavailable: {e}"))?;
                let snapshot = snapshot.map_err(|e| anyhow!("build export snapshot: {e}"))?;
                let job = GpuExportJob::bytes(
                    service,
                    snapshot,
                    1.0,
                    smart,
                    GpuExportFormat::Png,
                    Default::default(),
                )
                .map_err(|e| anyhow!("start GPU PNG export: {e}"))?;
                let bytes = Self::poll_export(job, cx.background_executor()).await?;
                Ok((bytes, w, h))
            }
            .await;

            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                this.export_task = None;
                on_done(this, result, window, cx);
            });
        }));
    }

    fn action_copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((region, [w, h])) = self.begin_export(window, cx) else {
            return;
        };
        let canvas = self.canvas.read(cx);
        let executor = cx.background_executor().clone();
        // Only untouched desktop selections have a directly usable source.
        // Stitched images, pins and annotations need the composited canvas.
        let pixels = if !self.standalone_image
            && !canvas.document().engine().has_document_content()
            && let (Some(desktop), Some(rect)) = (self.desktop.clone(), self.selection)
        {
            executor.spawn(async move { desktop.crop(rect) })
        } else {
            let snapshot = canvas
                .snapshot()
                .and_then(|s| s.with_presentation(CanvasPresentation::default()))
                .and_then(|s| s.with_region(region, [w, h]));
            let smart = canvas.smart_erase_snapshot();
            let service = window.gpu_service();
            cx.spawn_in(window, async move |_, cx| {
                let service = service.map_err(|e| anyhow!("GPU service unavailable: {e}"))?;
                let snapshot = snapshot.map_err(|e| anyhow!("build export snapshot: {e}"))?;
                let job = GpuExportJob::rgba(service, snapshot, smart, Default::default())
                    .map_err(|e| anyhow!("start GPU export: {e}"))?;
                Self::poll_export(job, cx.background_executor()).await
            })
        };
        let config = self.config.clone();
        self.export_task = Some(cx.spawn_in(window, async move |this, cx| {
            let result: Result<()> = async {
                let rgba = std::sync::Arc::new(pixels.await?);
                if rgba.dimensions() != (w, h) {
                    return Err(anyhow!("截图尺寸与选区不一致"));
                }
                let bitmap = rgba.clone();
                let dib = executor.spawn(async move { ClipboardBlock::dib(&bitmap) });
                let png = executor.spawn(async move { ClipboardBlock::png(&rgba) });
                let dib = dib.await?;
                let (png, bytes) = png.await?;
                // Commit on the owner thread only while this editor is alive.
                this.update_in(cx, |this, _, _| {
                    copy_image_to_clipboard(this.hwnd, dib, png)
                        .map_err(|err| anyhow!("复制到剪贴板失败: {err}"))?;
                    if config.auto_quit
                        && let Some(hwnd) = this.hwnd
                    {
                        use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};
                        unsafe {
                            let _ = ShowWindow(hwnd, SW_HIDE);
                        }
                    }
                    Ok::<_, anyhow::Error>(())
                })??;
                // Keep the session alive until the host can read both artifacts.
                executor
                    .spawn(async move { config.publish_capture("copy", &bytes, w, h) })
                    .await
                    .map_err(|e| anyhow!("已复制，保存截图历史失败: {e}"))
            }
            .await;
            let _ = this.update_in(cx, |this, _, cx| {
                this.busy = false;
                this.export_task = None;
                match result {
                    Ok(()) if this.config.auto_quit => crate::resident::finish(cx),
                    Ok(()) => this.show_toast("已复制到剪贴板", cx),
                    Err(err) => {
                        if this.config.auto_quit
                            && let Some(hwnd) = this.hwnd
                        {
                            window_win32::show_and_activate_overlay(hwnd);
                        }
                        this.error = Some(err.to_string().into());
                        cx.notify();
                    }
                }
            });
        }));
    }

    fn action_ocr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.config.ocr_enabled || self.config.edit_pin {
            return;
        }
        self.export_png_async(window, cx, |this, result, _window, cx| match result {
            Ok((png_bytes, w, h)) => {
                if let Err(err) = this.config.publish_capture("ocr", &png_bytes, w, h) {
                    this.error = Some(format!("提交 OCR 失败: {err}").into());
                    cx.notify();
                    return;
                }
                crate::resident::finish(cx);
            }
            Err(err) => {
                this.error = Some(err.to_string().into());
                cx.notify();
            }
        });
    }

    fn action_save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.config.edit_pin {
            self.action_pin(window, cx);
            return;
        }
        self.export_png_async(window, cx, |this, result, window, cx| match result {
            Ok((png_bytes, w, h)) => {
                let default_dir = std::env::var_os("USERPROFILE")
                    .map(|p| std::path::PathBuf::from(p).join("Pictures"))
                    .filter(|p| p.is_dir())
                    .unwrap_or_else(|| std::env::current_dir().unwrap_or_default());
                let dialog = cx.prompt_for_new_path(&default_dir, Some("screenshot.png"));
                this.busy = true;
                cx.notify();
                this.export_task = Some(cx.spawn_in(window, async move |this, cx| {
                    let chosen = dialog.await;
                    let _ = this.update_in(cx, |this, _window, cx| {
                        this.busy = false;
                        this.export_task = None;
                        if let Ok(Ok(Some(path))) = chosen {
                            if let Err(err) = write_atomic(&path, &png_bytes) {
                                this.error = Some(format!("保存文件失败: {err}").into());
                                cx.notify();
                                return;
                            }
                            let _ = this.config.publish_capture("save", &png_bytes, w, h);
                            if this.config.auto_quit {
                                crate::resident::finish(cx);
                            } else {
                                this.show_toast("已保存图片", cx);
                            }
                        }
                        cx.notify();
                    });
                }));
            }
            Err(err) => {
                this.error = Some(err.to_string().into());
                cx.notify();
            }
        });
    }

    fn action_pin(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.config.pin_host && !self.config.edit_pin {
            return;
        }
        self.export_png_async(window, cx, |this, result, window, cx| match result {
            Ok((png_bytes, w, h)) => {
                let (_, _, origin) = match this.export_region_spec() {
                    Ok(spec) => spec,
                    Err(err) => {
                        this.error = Some(err.to_string().into());
                        cx.notify();
                        return;
                    }
                };
                let source_png = match this
                    .extract_pristine_source()
                    .and_then(|rgba| encode_png(&rgba))
                {
                    Ok(bytes) => bytes,
                    Err(err) => {
                        this.error = Some(format!("生成原图失败: {err}").into());
                        cx.notify();
                        return;
                    }
                };
                let doc_json =
                    match encode_pin_document(this.canvas.read(cx).document(), w, h, origin) {
                        Ok(bytes) => bytes,
                        Err(err) => {
                            this.error = Some(format!("序列化标注文档失败: {err}").into());
                            cx.notify();
                            return;
                        }
                    };
                this.pin_attempt = this.pin_attempt.saturating_add(1);
                let attempt = this.pin_attempt;
                let bounds = this.pin_bounds();
                if let Err(err) = this.config.publish_pin(
                    attempt,
                    &png_bytes,
                    &source_png,
                    &doc_json,
                    w,
                    h,
                    bounds,
                ) {
                    this.error = Some(format!("发送贴图请求失败: {err}").into());
                    cx.notify();
                    return;
                }
                this.busy = true;
                cx.notify();
                // Wait for spark233 host pin acknowledgement (`pin-<attempt>.ack`).
                this.export_task = Some(cx.spawn_in(window, async move |this, cx| {
                    loop {
                        cx.background_executor()
                            .timer(Duration::from_millis(50))
                            .await;
                        let done = this.update_in(cx, |this, _window, cx| {
                            if this.config.cancel_requested() {
                                crate::resident::finish(cx);
                                return true;
                            }
                            if let Some(accepted) = this.config.poll_pin_ack(attempt) {
                                this.busy = false;
                                this.export_task = None;
                                if accepted {
                                    crate::resident::finish(cx);
                                } else {
                                    this.error = Some("宿主拒绝了贴图请求".into());
                                    cx.notify();
                                }
                                return true;
                            }
                            false
                        });
                        if !matches!(done, Ok(false)) {
                            break;
                        }
                    }
                }));
            }
            Err(err) => {
                this.error = Some(err.to_string().into());
                cx.notify();
            }
        });
    }

    fn action_qr(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.export_png_async(window, cx, |this, result, _window, cx| match result {
            Ok((png_bytes, _, _)) => {
                match image::load_from_memory_with_format(&png_bytes, ImageFormat::Png) {
                    Ok(img) => {
                        let codes = qr::decode_qr_codes(&img.to_rgba8());
                        if codes.is_empty() {
                            this.qr_results = None;
                            this.show_toast("选区内未检测到二维码", cx);
                        } else {
                            this.qr_results = Some(codes);
                            cx.notify();
                        }
                    }
                    Err(err) => {
                        this.error = Some(format!("二维码解码失败: {err}").into());
                        cx.notify();
                    }
                }
            }
            Err(err) => {
                this.error = Some(err.to_string().into());
                cx.notify();
            }
        });
    }

    fn action_start_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.standalone_image || self.busy {
            return;
        }
        let (Some(desktop), Some(rect)) = (&self.desktop, self.selection) else {
            return;
        };
        let region = match CaptureRegion::new(
            desktop.virtual_left + rect.x,
            desktop.virtual_top + rect.y,
            rect.width,
            rect.height,
        ) {
            Ok(r) => r,
            Err(err) => {
                self.error = Some(format!("无效滚动选区: {err}").into());
                cx.notify();
                return;
            }
        };

        // Move the overlay into a compact floating bar outside the capture region so wheel events
        // go directly to the underlying target window.
        let scale = window.scale_factor();
        let bar_w = (420.0 * scale).round() as i32;
        let bar_h = (56.0 * scale).round() as i32;
        let monitor = desktop.monitor_containing(rect.x + rect.width as i32 / 2, rect.y);
        let bar_x = (desktop.virtual_left + rect.x).clamp(
            desktop.virtual_left + monitor.x + 8,
            desktop.virtual_left + monitor.right() - bar_w - 8,
        );
        let below_y = desktop.virtual_top + rect.bottom() + 12;
        let above_y = desktop.virtual_top + rect.y - bar_h - 12;
        let bar_y = if below_y + bar_h <= desktop.virtual_top + monitor.bottom() - 8 {
            below_y
        } else if above_y >= desktop.virtual_top + monitor.y + 8 {
            above_y
        } else {
            desktop.virtual_top + monitor.bottom() - bar_h - 16
        };
        if let Some(hwnd) = self.hwnd {
            window_win32::move_topmost_window(hwnd, bar_x, bar_y, bar_w, bar_h, true);
        }

        match ScrollSession::start(region, self.config.max_side, self.config.max_pixels) {
            Ok(session) => {
                self.scroll = Some(session);
                self.mode = AppMode::Scrolling;
                self.qr_results = None;
                self.error = None;
                cx.notify();
            }
            Err(err) => {
                self.error = Some(format!("启动长截图失败: {err}").into());
                cx.notify();
            }
        }
    }

    fn action_finish_scroll(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(session) = self.scroll.take() else {
            return;
        };
        match session.finish() {
            Ok(stitched) => {
                let (w, h) = stitched.dimensions();
                let mut document = CanvasDocument::default();
                match SourceImage::new(stitched.clone()) {
                    Ok(source) => document.set_background(Some(source)),
                    Err(err) => {
                        self.error = Some(format!("长截图超出画布限制: {err}").into());
                        self.mode = AppMode::Editing;
                        cx.notify();
                        return;
                    }
                }
                self.standalone_image = true;
                self.standalone_source = Some(stitched);
                self.image_origin = [0.0, 0.0];
                self.image_size = [w, h];
                self.selection = Some(PixelRect {
                    x: 0,
                    y: 0,
                    width: w,
                    height: h,
                });
                self.mode = AppMode::Editing;
                let _ = self.canvas.update(cx, |canvas, cx| {
                    canvas.replace_document(document, window, cx)
                });
                self.sync_canvas_options(window, cx);
                if let (Some(hwnd), Some(desktop)) = (self.hwnd, &self.desktop) {
                    let monitor = desktop.monitors.first().copied().unwrap_or(PixelRect {
                        x: 0,
                        y: 0,
                        width: desktop.virtual_width,
                        height: desktop.virtual_height,
                    });
                    let win_w = ((monitor.width as f32 * 0.82) as i32)
                        .min((w as i32 + 120).max(900))
                        .max(720);
                    let win_h = ((monitor.height as f32 * 0.85) as i32)
                        .min((h as i32 + 160).max(620))
                        .max(540);
                    let win_x =
                        desktop.virtual_left + monitor.x + (monitor.width as i32 - win_w) / 2;
                    let win_y =
                        desktop.virtual_top + monitor.y + (monitor.height as i32 - win_h) / 2;
                    window_win32::configure_editor_window(hwnd, win_x, win_y, win_w, win_h);
                }
                self.canvas.update(cx, |canvas, cx| canvas.fit(window, cx));
                self.show_toast(format!("长截图完成 ({w} × {h})"), cx);
            }
            Err(err) => {
                self.error = Some(format!("长截图拼接失败: {err}").into());
                cx.notify();
            }
        }
    }

    fn action_cancel_scroll(&mut self, cx: &mut Context<Self>) {
        if let Some(session) = self.scroll.take() {
            session.cancel();
        }
        crate::resident::finish(cx);
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.canvas.read(cx).has_text_draft() {
            return;
        }
        let key = event.keystroke.key.as_str();
        let ctrl = event.keystroke.modifiers.control;
        let shift = event.keystroke.modifiers.shift;

        match self.mode {
            AppMode::Selecting => match key {
                "escape" => {
                    window.prevent_default();
                    cx.stop_propagation();
                    crate::resident::finish(cx);
                }
                "c" => {
                    if let (Some(desktop), Some((x, y))) = (&self.desktop, self.cursor_px)
                        && let Some(pixel) = desktop.pixel_at(x, y)
                    {
                        let text = if shift {
                            magnifier::format_rgb(pixel)
                        } else {
                            magnifier::format_hex(pixel)
                        };
                        if copy_text_to_clipboard(&text).is_ok() {
                            self.show_toast(format!("已复制颜色 {text}"), cx);
                        }
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                }
                _ => {}
            },
            AppMode::Scrolling => match key {
                "escape" => {
                    window.prevent_default();
                    cx.stop_propagation();
                    self.action_cancel_scroll(cx);
                }
                "enter" => {
                    window.prevent_default();
                    cx.stop_propagation();
                    self.action_finish_scroll(window, cx);
                }
                "space" => {
                    if let Some(scroll) = &self.scroll {
                        scroll.toggle_auto_scroll();
                        cx.notify();
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                }
                _ => {}
            },
            AppMode::Editing => {
                if ctrl && key == "z" {
                    self.canvas.update(cx, |canvas, cx| {
                        canvas.command(|e, _| e.undo_with_viewport_changes(), window, cx)
                    });
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if ctrl && key == "y" {
                    self.canvas.update(cx, |canvas, cx| {
                        canvas.command(|e, _| e.redo_with_viewport_changes(), window, cx)
                    });
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if ctrl && key == "s" {
                    self.action_save(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if ctrl && key == "c" {
                    self.action_copy(window, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                match key {
                    "enter" => {
                        if self.config.edit_pin {
                            self.action_pin(window, cx);
                        } else {
                            self.action_copy(window, cx);
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                    "escape" => {
                        if self.qr_results.is_some() {
                            self.qr_results = None;
                            cx.notify();
                        } else {
                            crate::resident::finish(cx);
                        }
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                    "v" if !ctrl => {
                        self.set_tool(draw::ActiveTool::Select, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                    "r" if !ctrl => {
                        self.set_tool(draw::ActiveTool::Shape, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                    "a" if !ctrl => {
                        self.set_tool(draw::ActiveTool::Arrow, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                    "l" if !ctrl => {
                        self.set_tool(draw::ActiveTool::Line, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                    "p" if !ctrl => {
                        self.set_tool(draw::ActiveTool::FreeDraw, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                    "t" if !ctrl => {
                        self.set_tool(draw::ActiveTool::Text, window, cx);
                        window.prevent_default();
                        cx.stop_propagation();
                    }
                    _ => {}
                }
            }
        }
    }

    fn apply_resize(&mut self, cur_px: (i32, i32), window: &mut Window, cx: &mut Context<Self>) {
        let (Some(resize), Some(desktop)) = (&self.resize, &self.desktop) else {
            return;
        };
        let dx = cur_px.0 - resize.start_px.0;
        let dy = cur_px.1 - resize.start_px.1;
        let init = resize.initial;
        let max_w = desktop.virtual_width as i32;
        let max_h = desktop.virtual_height as i32;

        let next = {
            let mut left = init.x;
            let mut top = init.y;
            let mut right = init.right();
            let mut bottom = init.bottom();
            if matches!(
                resize.edge,
                ResizeEdge::West | ResizeEdge::NorthWest | ResizeEdge::SouthWest
            ) {
                left = (left + dx).clamp(0, right - 4);
            }
            if matches!(
                resize.edge,
                ResizeEdge::East | ResizeEdge::NorthEast | ResizeEdge::SouthEast
            ) {
                right = (right + dx).clamp(left + 4, max_w);
            }
            if matches!(
                resize.edge,
                ResizeEdge::North | ResizeEdge::NorthWest | ResizeEdge::NorthEast
            ) {
                top = (top + dy).clamp(0, bottom - 4);
            }
            if matches!(
                resize.edge,
                ResizeEdge::South | ResizeEdge::SouthWest | ResizeEdge::SouthEast
            ) {
                bottom = (bottom + dy).clamp(top + 4, max_h);
            }
            PixelRect::from_points(left, top, right, bottom)
        };
        self.selection = Some(next);
        self.sync_canvas_options(window, cx);
        cx.notify();
    }

    fn render_dim_mask(
        &self,
        rect: PixelRect,
        scale: f32,
        viewport: Size<Pixels>,
    ) -> impl IntoElement {
        let rx = rect.x as f32 / scale;
        let ry = rect.y as f32 / scale;
        let rw = rect.width as f32 / scale;
        let rh = rect.height as f32 / scale;
        let vw = f32::from(viewport.width);
        let vh = f32::from(viewport.height);
        let shade = rgba(0x02061790);

        div()
            .absolute()
            .inset_0()
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top_0()
                    .w(px(vw))
                    .h(px(ry.max(0.0)))
                    .bg(shade),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(ry + rh))
                    .w(px(vw))
                    .h(px((vh - (ry + rh)).max(0.0)))
                    .bg(shade),
            )
            .child(
                div()
                    .absolute()
                    .left_0()
                    .top(px(ry))
                    .w(px(rx.max(0.0)))
                    .h(px(rh))
                    .bg(shade),
            )
            .child(
                div()
                    .absolute()
                    .left(px(rx + rw))
                    .top(px(ry))
                    .w(px((vw - (rx + rw)).max(0.0)))
                    .h(px(rh))
                    .bg(shade),
            )
            // Selection border + size badge
            .child(
                div()
                    .absolute()
                    .left(px(rx))
                    .top(px(ry))
                    .w(px(rw))
                    .h(px(rh))
                    .border_2()
                    .border_color(rgb(0x38bdf8)),
            )
            .child(
                div()
                    .absolute()
                    .left(px(rx.max(6.0)))
                    .top(px(if ry >= 28.0 { ry - 26.0 } else { ry + 6.0 }))
                    .px(px(8.0))
                    .py(px(2.0))
                    .rounded(px(4.0))
                    .bg(rgba(0x0f172ae0))
                    .text_xs()
                    .text_color(rgb(0xf8fafc))
                    .child({
                        let levels = self.hover_level_count();
                        if self.mode == AppMode::Selecting
                            && !self.drag.as_ref().is_some_and(|d| d.moved)
                            && levels > 1
                        {
                            let level = (self.hover_depth + 1).min(levels);
                            format!(
                                "{} × {}  ({}/{levels} 层 · 滚轮切换)",
                                rect.width, rect.height, level
                            )
                        } else {
                            format!("{} × {}", rect.width, rect.height)
                        }
                    }),
            )
    }

    fn render_resize_handles(
        &self,
        rect: PixelRect,
        scale: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let rx = rect.x as f32 / scale;
        let ry = rect.y as f32 / scale;
        let rw = rect.width as f32 / scale;
        let rh = rect.height as f32 / scale;
        let handles = [
            ("nw", rx - 4.0, ry - 4.0, ResizeEdge::NorthWest),
            ("n", rx + rw / 2.0 - 4.0, ry - 4.0, ResizeEdge::North),
            ("ne", rx + rw - 4.0, ry - 4.0, ResizeEdge::NorthEast),
            ("w", rx - 4.0, ry + rh / 2.0 - 4.0, ResizeEdge::West),
            ("e", rx + rw - 4.0, ry + rh / 2.0 - 4.0, ResizeEdge::East),
            ("sw", rx - 4.0, ry + rh - 4.0, ResizeEdge::SouthWest),
            ("s", rx + rw / 2.0 - 4.0, ry + rh - 4.0, ResizeEdge::South),
            ("se", rx + rw - 4.0, ry + rh - 4.0, ResizeEdge::SouthEast),
        ];
        let mut layer = div().absolute().inset_0();
        for (id, hx, hy, edge) in handles {
            layer = layer.child(
                div()
                    .id(id)
                    .absolute()
                    .left(px(hx))
                    .top(px(hy))
                    .w(px(9.0))
                    .h(px(9.0))
                    .rounded(px(2.0))
                    .bg(rgb(0xf8fafc))
                    .border_1()
                    .border_color(rgb(0x0284c7))
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                            if let Some(initial) = this.selection {
                                this.resize = Some(ResizeState {
                                    edge,
                                    start_px: this.logical_to_px(event.position, window),
                                    initial,
                                });
                                cx.stop_propagation();
                            }
                        }),
                    ),
            );
        }
        layer
    }

    // This UI builder is called throughout the toolbar. Keep the button identity,
    // visual states, callback and GPUI context explicit at each call site.
    #[allow(clippy::too_many_arguments)]
    fn tool_btn(
        &self,
        id: &'static str,
        label: &'static str,
        active: bool,
        enabled: bool,
        accent: bool,
        on_click: impl Fn(&mut Self, &mut Window, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let bg = if accent {
            rgb(0x0284c7)
        } else if active {
            rgb(0x1e3a5f)
        } else {
            rgba(0x00000000)
        };
        let fg = if !enabled {
            rgb(0x64748b)
        } else if accent {
            rgb(0xffffff)
        } else if active {
            rgb(0x38bdf8)
        } else {
            rgb(0xe2e8f0)
        };
        div()
            .id(id)
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(5.0))
            .bg(bg)
            .text_xs()
            .text_color(fg)
            .cursor_default()
            .when(enabled, |el| {
                el.hover(move |s| s.bg(if accent { rgb(0x0369a1) } else { rgb(0x334155) }))
            })
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if enabled {
                    on_click(this, window, cx);
                }
                cx.stop_propagation();
            }))
            .child(label)
    }

    fn render_toolbar(
        &self,
        scale: f32,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let active = self.active_tool(cx);
        let history = self.canvas.read(cx).document().engine().history_state();
        let toolbar_state = self
            .canvas
            .read(cx)
            .document()
            .engine()
            .viewport_style_toolbar_state(self.canvas.read(cx).session().viewport())
            .ok();
        let filter_type = toolbar_state
            .as_ref()
            .map(|s| s.filter_style.filter_type)
            .unwrap_or(draw::CanvasFilterType::Mosaic);
        let shape_kind = toolbar_state
            .as_ref()
            .map(|s| s.shape_style.shape)
            .unwrap_or(draw::HighlightShape::Rectangle);
        let fill_style = toolbar_state
            .as_ref()
            .map(|s| s.shape_style.fill_style)
            .unwrap_or(draw::FillStyle::Border);
        let busy = self.busy;

        let shape_label = match shape_kind {
            draw::HighlightShape::Rectangle => "矩形",
            draw::HighlightShape::Ellipse => "椭圆",
            draw::HighlightShape::Diamond => "菱形",
            _ => "形状",
        };
        let is_mosaic = matches!(
            active,
            draw::ActiveTool::RectangleFilter | draw::ActiveTool::PenFilter
        ) && filter_type != draw::CanvasFilterType::SmartErase;
        let is_smart_erase = matches!(
            active,
            draw::ActiveTool::RectangleFilter | draw::ActiveTool::PenFilter
        ) && filter_type == draw::CanvasFilterType::SmartErase;
        let is_eraser = matches!(
            active,
            draw::ActiveTool::Eraser
                | draw::ActiveTool::RectangleEraser
                | draw::ActiveTool::BrushEraser
        );

        let mut main_row = div()
            .flex()
            .items_center()
            .gap(px(2.0))
            .child(self.tool_btn(
                "t-select",
                "选择",
                active == draw::ActiveTool::Select,
                true,
                false,
                |t, w, cx| t.set_tool(draw::ActiveTool::Select, w, cx),
                cx,
            ))
            .child(self.tool_btn(
                "t-shape",
                shape_label,
                active == draw::ActiveTool::Shape,
                true,
                false,
                |t, w, cx| {
                    if t.active_tool(cx) == draw::ActiveTool::Shape {
                        t.cycle_shape_variant(w, cx);
                    } else {
                        t.set_tool(draw::ActiveTool::Shape, w, cx);
                    }
                },
                cx,
            ))
            .child(self.tool_btn(
                "t-arrow",
                "箭头",
                active == draw::ActiveTool::Arrow,
                true,
                false,
                |t, w, cx| t.set_tool(draw::ActiveTool::Arrow, w, cx),
                cx,
            ))
            .child(self.tool_btn(
                "t-line",
                "直线",
                active == draw::ActiveTool::Line,
                true,
                false,
                |t, w, cx| t.set_tool(draw::ActiveTool::Line, w, cx),
                cx,
            ))
            .child(self.tool_btn(
                "t-pen",
                "画笔",
                active == draw::ActiveTool::FreeDraw,
                true,
                false,
                |t, w, cx| t.set_tool(draw::ActiveTool::FreeDraw, w, cx),
                cx,
            ))
            .child(self.tool_btn(
                "t-hl",
                "荧光笔",
                active == draw::ActiveTool::PenHighlight,
                true,
                false,
                |t, w, cx| t.set_tool(draw::ActiveTool::PenHighlight, w, cx),
                cx,
            ))
            .child(self.tool_btn(
                "t-text",
                "文字",
                active == draw::ActiveTool::Text,
                true,
                false,
                |t, w, cx| t.set_tool(draw::ActiveTool::Text, w, cx),
                cx,
            ))
            .child(self.tool_btn(
                "t-num",
                "序号",
                active == draw::ActiveTool::SerialNumber,
                true,
                false,
                |t, w, cx| t.set_tool(draw::ActiveTool::SerialNumber, w, cx),
                cx,
            ))
            .child(self.tool_btn(
                "t-mosaic",
                "马赛克",
                is_mosaic,
                true,
                false,
                |t, w, cx| {
                    t.set_filter_type(
                        draw::CanvasFilterType::Mosaic,
                        draw::ActiveTool::PenFilter,
                        w,
                        cx,
                    )
                },
                cx,
            ))
            .child(self.tool_btn(
                "t-erase",
                "智能擦除",
                is_smart_erase,
                true,
                false,
                |t, w, cx| {
                    t.set_filter_type(
                        draw::CanvasFilterType::SmartErase,
                        draw::ActiveTool::PenFilter,
                        w,
                        cx,
                    )
                },
                cx,
            ))
            .child(self.tool_btn(
                "t-eraser",
                "橡皮",
                is_eraser,
                true,
                false,
                |t, w, cx| t.set_tool(draw::ActiveTool::Eraser, w, cx),
                cx,
            ))
            .child(self.tool_btn(
                "t-mag",
                "放大镜",
                active == draw::ActiveTool::Magnifier,
                true,
                false,
                |t, w, cx| t.set_tool(draw::ActiveTool::Magnifier, w, cx),
                cx,
            ))
            .child(div().w(px(1.0)).h(px(16.0)).mx(px(4.0)).bg(rgb(0x334155)))
            .child(self.tool_btn(
                "a-undo",
                "撤销",
                false,
                history.can_undo && !busy,
                false,
                |t, w, cx| {
                    t.canvas.update(cx, |c, cx| {
                        c.command(|e, _| e.undo_with_viewport_changes(), w, cx)
                    });
                },
                cx,
            ))
            .child(self.tool_btn(
                "a-redo",
                "重做",
                false,
                history.can_redo && !busy,
                false,
                |t, w, cx| {
                    t.canvas.update(cx, |c, cx| {
                        c.command(|e, _| e.redo_with_viewport_changes(), w, cx)
                    });
                },
                cx,
            ));

        if !self.standalone_image && !self.config.edit_pin {
            main_row = main_row.child(self.tool_btn(
                "a-scroll",
                "长截图",
                false,
                !busy,
                false,
                |t, w, cx| t.action_start_scroll(w, cx),
                cx,
            ));
        }

        main_row = main_row
            .child(self.tool_btn(
                "a-qr",
                "二维码",
                self.qr_results.is_some(),
                !busy,
                false,
                |t, w, cx| t.action_qr(w, cx),
                cx,
            ))
            .child(div().w(px(1.0)).h(px(16.0)).mx(px(4.0)).bg(rgb(0x334155)));

        if self.config.ocr_enabled && !self.config.edit_pin {
            main_row = main_row.child(self.tool_btn(
                "a-ocr",
                "OCR",
                false,
                !busy,
                false,
                |t, w, cx| t.action_ocr(w, cx),
                cx,
            ));
        }
        if self.config.pin_host && !self.config.edit_pin {
            main_row = main_row.child(self.tool_btn(
                "a-pin",
                "贴图",
                false,
                !busy,
                false,
                |t, w, cx| t.action_pin(w, cx),
                cx,
            ));
        }

        main_row = main_row
            .child(self.tool_btn(
                "a-save",
                if self.config.edit_pin {
                    "保存"
                } else {
                    "另存"
                },
                false,
                !busy,
                self.config.edit_pin,
                |t, w, cx| t.action_save(w, cx),
                cx,
            ))
            .child(self.tool_btn(
                "a-cancel",
                "取消",
                false,
                true,
                false,
                |_, _, cx| crate::resident::finish(cx),
                cx,
            ));

        if !self.config.edit_pin {
            main_row = main_row.child(self.tool_btn(
                "a-copy",
                if busy { "处理中..." } else { "复制 ✓" },
                false,
                !busy,
                true,
                |t, w, cx| t.action_copy(w, cx),
                cx,
            ));
        }

        // Contextual secondary style bar
        let show_style_row = active != draw::ActiveTool::Select;
        let mut style_row = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .pt(px(4.0))
            .border_t_1()
            .border_color(rgb(0x334155));
        if is_mosaic || is_smart_erase {
            style_row = style_row
                .child(self.tool_btn(
                    "f-mosaic",
                    "马赛克",
                    filter_type == draw::CanvasFilterType::Mosaic,
                    true,
                    false,
                    |t, w, cx| {
                        t.set_filter_type(draw::CanvasFilterType::Mosaic, t.active_tool(cx), w, cx)
                    },
                    cx,
                ))
                .child(self.tool_btn(
                    "f-blur",
                    "高斯模糊",
                    filter_type == draw::CanvasFilterType::GaussianBlur,
                    true,
                    false,
                    |t, w, cx| {
                        t.set_filter_type(
                            draw::CanvasFilterType::GaussianBlur,
                            t.active_tool(cx),
                            w,
                            cx,
                        )
                    },
                    cx,
                ))
                .child(self.tool_btn(
                    "f-smart",
                    "智能擦除",
                    filter_type == draw::CanvasFilterType::SmartErase,
                    true,
                    false,
                    |t, w, cx| {
                        t.set_filter_type(
                            draw::CanvasFilterType::SmartErase,
                            t.active_tool(cx),
                            w,
                            cx,
                        )
                    },
                    cx,
                ))
                .child(div().w(px(1.0)).h(px(14.0)).bg(rgb(0x334155)))
                .child(self.tool_btn(
                    "f-area",
                    "框选",
                    active == draw::ActiveTool::RectangleFilter,
                    true,
                    false,
                    |t, w, cx| t.set_tool(draw::ActiveTool::RectangleFilter, w, cx),
                    cx,
                ))
                .child(self.tool_btn(
                    "f-brush",
                    "涂抹",
                    active == draw::ActiveTool::PenFilter,
                    true,
                    false,
                    |t, w, cx| t.set_tool(draw::ActiveTool::PenFilter, w, cx),
                    cx,
                ));
        } else if is_eraser {
            style_row = style_row
                .child(self.tool_btn(
                    "e-obj",
                    "对象橡皮",
                    active == draw::ActiveTool::Eraser,
                    true,
                    false,
                    |t, w, cx| t.set_tool(draw::ActiveTool::Eraser, w, cx),
                    cx,
                ))
                .child(self.tool_btn(
                    "e-rect",
                    "还原区域",
                    active == draw::ActiveTool::RectangleEraser,
                    true,
                    false,
                    |t, w, cx| t.set_tool(draw::ActiveTool::RectangleEraser, w, cx),
                    cx,
                ))
                .child(self.tool_btn(
                    "e-brush",
                    "还原画笔",
                    active == draw::ActiveTool::BrushEraser,
                    true,
                    false,
                    |t, w, cx| t.set_tool(draw::ActiveTool::BrushEraser, w, cx),
                    cx,
                ));
        } else {
            for (idx, &(hex, bytes)) in COLOR_SWATCHES.iter().enumerate() {
                let id = match idx {
                    0 => "c0",
                    1 => "c1",
                    2 => "c2",
                    3 => "c3",
                    4 => "c4",
                    5 => "c5",
                    6 => "c6",
                    7 => "c7",
                    _ => "c8",
                };
                style_row = style_row.child(
                    div()
                        .id(id)
                        .w(px(16.0))
                        .h(px(16.0))
                        .rounded_full()
                        .bg(rgb(hex))
                        .border_1()
                        .border_color(rgb(0x94a3b8))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.apply_color(bytes, window, cx);
                            cx.stop_propagation();
                        })),
                );
            }
            style_row = style_row.child(div().w(px(1.0)).h(px(14.0)).bg(rgb(0x334155)));
            for (idx, &w_val) in WIDTH_PRESETS.iter().enumerate() {
                let (id, label) = match idx {
                    0 => ("w0", "细"),
                    1 => ("w1", "中"),
                    2 => ("w2", "粗"),
                    _ => ("w3", "特粗"),
                };
                style_row = style_row.child(self.tool_btn(
                    id,
                    label,
                    false,
                    true,
                    false,
                    move |t, w, cx| t.apply_stroke_width(w_val, w, cx),
                    cx,
                ));
            }
            if active == draw::ActiveTool::Shape {
                style_row = style_row.child(self.tool_btn(
                    "s-fill",
                    if fill_style == draw::FillStyle::Solid {
                        "实心"
                    } else {
                        "描边"
                    },
                    fill_style == draw::FillStyle::Solid,
                    true,
                    false,
                    |t, w, cx| t.cycle_fill_style(w, cx),
                    cx,
                ));
            }
        }

        let bar = div()
            .px(px(8.0))
            .py(px(6.0))
            .rounded(px(8.0))
            .bg(rgba(0x0f172af0))
            .border_1()
            .border_color(rgb(0x334155))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(main_row)
            .when(show_style_row, |el| el.child(style_row));

        if self.standalone_image {
            return div()
                .flex()
                .justify_center()
                .p(px(8.0))
                .bg(rgb(0x0b1220))
                .border_b_1()
                .border_color(rgb(0x1e293b))
                .child(bar);
        }

        // Floating positioning near selection rect in fullscreen overlay
        let rect = self.selection.unwrap_or(PixelRect {
            x: 0,
            y: 0,
            width: 300,
            height: 200,
        });
        let rx = rect.x as f32 / scale;
        let ry = rect.y as f32 / scale;
        let rw = rect.width as f32 / scale;
        let rh = rect.height as f32 / scale;
        let vw = f32::from(viewport.width);
        let vh = f32::from(viewport.height);
        let approx_h = if show_style_row { 78.0 } else { 42.0 };
        let approx_w = 880.0_f32.min(vw - 16.0);
        let left = (rx + rw - approx_w)
            .max(8.0)
            .min((vw - approx_w - 8.0).max(8.0));
        let top = if ry + rh + 10.0 + approx_h <= vh - 8.0 {
            ry + rh + 10.0
        } else if ry - 10.0 - approx_h >= 8.0 {
            ry - 10.0 - approx_h
        } else {
            (vh - approx_h - 12.0).max(8.0)
        };

        div().absolute().left(px(left)).top(px(top)).child(bar)
    }

    fn render_qr_panel(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let codes = self.qr_results.as_ref()?;
        let mut list = div()
            .absolute()
            .right(px(16.0))
            .top(px(16.0))
            .w(px(360.0))
            .p(px(12.0))
            .rounded(px(8.0))
            .bg(rgba(0x0f172af2))
            .border_1()
            .border_color(rgb(0x38bdf8))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .text_xs()
            .text_color(rgb(0xf8fafc))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(format!("识别到 {} 个二维码", codes.len())),
                    )
                    .child(self.tool_btn(
                        "qr-close",
                        "关闭",
                        false,
                        true,
                        false,
                        |t, _, cx| {
                            t.qr_results = None;
                            cx.notify();
                        },
                        cx,
                    )),
            );

        for (idx, code) in codes.iter().enumerate() {
            let text_copy = code.clone();
            let text_open = code.clone();
            let is_url = code.starts_with("http://") || code.starts_with("https://");
            list = list.child(
                div()
                    .p(px(8.0))
                    .rounded(px(6.0))
                    .bg(rgb(0x1e293b))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(div().text_color(rgb(0xe2e8f0)).child(code.clone()))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.0))
                            .child(
                                div()
                                    .id(("qr-copy", idx))
                                    .px(px(8.0))
                                    .py(px(3.0))
                                    .rounded(px(4.0))
                                    .bg(rgb(0x0284c7))
                                    .text_color(rgb(0xffffff))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if copy_text_to_clipboard(&text_copy).is_ok() {
                                            this.show_toast("已复制二维码内容", cx);
                                        }
                                        cx.stop_propagation();
                                    }))
                                    .child("复制"),
                            )
                            .when(is_url, |el| {
                                el.child(
                                    div()
                                        .id(("qr-open", idx))
                                        .px(px(8.0))
                                        .py(px(3.0))
                                        .rounded(px(4.0))
                                        .bg(rgb(0x334155))
                                        .text_color(rgb(0xf8fafc))
                                        .on_click(cx.listener(move |_, _, _, cx| {
                                            window_win32::open_url(&text_open);
                                            cx.stop_propagation();
                                        }))
                                        .child("打开链接"),
                                )
                            }),
                    ),
            );
        }
        Some(list)
    }

    fn render_scroll_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let status = self
            .scroll
            .as_ref()
            .map(ScrollSession::status)
            .unwrap_or_default();
        let state_text = if let Some(err) = &status.error {
            err.clone()
        } else if status.reached_end {
            "已到底部，可手动滚动或点完成".into()
        } else if status.auto_scroll {
            "自动滚动拼接中...".into()
        } else {
            "已暂停，请手动滚动页面".into()
        };

        div()
            .size_full()
            .px(px(12.0))
            .bg(rgb(0x0f172a))
            .border_1()
            .border_color(rgb(0x38bdf8))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.0))
            .text_xs()
            .text_color(rgb(0xf8fafc))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(format!(
                        "{} × {} px · {} 帧",
                        status.width, status.height, status.frames
                    )))
                    .child(div().text_color(rgb(0x94a3b8)).child(state_text)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .child(self.tool_btn(
                        "sc-toggle",
                        if status.auto_scroll {
                            "暂停"
                        } else {
                            "继续"
                        },
                        false,
                        true,
                        false,
                        |t, _, cx| {
                            if let Some(scroll) = &t.scroll {
                                scroll.toggle_auto_scroll();
                                cx.notify();
                            }
                        },
                        cx,
                    ))
                    .child(self.tool_btn(
                        "sc-cancel",
                        "取消",
                        false,
                        true,
                        false,
                        |t, _, cx| t.action_cancel_scroll(cx),
                        cx,
                    ))
                    .child(self.tool_btn(
                        "sc-done",
                        "完成",
                        false,
                        true,
                        true,
                        |t, w, cx| t.action_finish_scroll(w, cx),
                        cx,
                    )),
            )
    }
}

impl Render for CaptureApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.mode != AppMode::Scrolling {
            self.sync_overlay_camera(window, cx);
        }
        if self.mode == AppMode::Scrolling {
            return div()
                .size_full()
                .track_focus(&self.focus)
                .font_family("Segoe UI")
                .capture_key_down(cx.listener(Self::handle_key_down))
                .child(self.render_scroll_bar(cx))
                .into_any_element();
        }

        let scale = window.scale_factor();
        let viewport = window.viewport_size();
        let selection = self.active_selection();

        if self.standalone_image {
            return div()
                .size_full()
                .track_focus(&self.focus)
                .font_family("Segoe UI")
                .bg(rgb(0x0b1220))
                .flex()
                .flex_col()
                .capture_key_down(cx.listener(Self::handle_key_down))
                .child(self.render_toolbar(scale, viewport, cx))
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h_0()
                        .min_w_0()
                        .child(self.canvas.clone())
                        .children(self.render_qr_panel(cx)),
                )
                .when_some(self.error.clone(), |el, err| {
                    el.child(
                        div()
                            .px(px(12.0))
                            .py(px(6.0))
                            .bg(rgb(0x7f1d1d))
                            .text_xs()
                            .text_color(rgb(0xfef2f2))
                            .child(err),
                    )
                })
                .when_some(self.toast.as_ref().map(|(t, _)| t.clone()), |el, toast| {
                    el.child(
                        div()
                            .absolute()
                            .bottom(px(16.0))
                            .left(px(16.0))
                            .px(px(10.0))
                            .py(px(6.0))
                            .rounded(px(6.0))
                            .bg(rgba(0x0f172ae8))
                            .border_1()
                            .border_color(rgb(0x38bdf8))
                            .text_xs()
                            .text_color(rgb(0xf8fafc))
                            .child(toast),
                    )
                })
                .into_any_element();
        }

        let is_selecting = self.mode == AppMode::Selecting;
        let is_resizing = self.resize.is_some();

        div()
            .id("capture-overlay")
            .relative()
            .size_full()
            .track_focus(&self.focus)
            .font_family("Segoe UI")
            .overflow_hidden()
            .capture_key_down(cx.listener(Self::handle_key_down))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(|this, _, window, cx| {
                    if this.mode == AppMode::Selecting {
                        crate::resident::finish(cx);
                    } else if this.active_tool(cx) != draw::ActiveTool::Select {
                        this.set_tool(draw::ActiveTool::Select, window, cx);
                    } else {
                        this.mode = AppMode::Selecting;
                        this.selection = None;
                        this.qr_results = None;
                        this.sync_canvas_options(window, cx);
                        cx.notify();
                    }
                }),
            )
            .child(self.canvas.clone())
            .when_some(selection, |el, rect| {
                el.child(self.render_dim_mask(rect, scale, viewport))
            })
            // During Selecting mode, place an interactive surface ABOVE CanvasView because
            // CanvasElement unconditionally calls stop_propagation() on mouse and scroll events.
            .when(is_selecting, |el| {
                el.child(
                    div()
                        .id("select-surface")
                        .absolute()
                        .inset_0()
                        .cursor_crosshair()
                        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                            this.cursor_logical = Some(event.position);
                            let prev_px = this.cursor_px;
                            let px_pos = this.logical_to_px(event.position, window);
                            this.cursor_px = Some(px_pos);
                            if let Some(drag) = &mut this.drag {
                                drag.current_px = px_pos;
                                if (px_pos.0 - drag.anchor_px.0).abs() >= 4
                                    || (px_pos.1 - drag.anchor_px.1).abs() >= 4
                                {
                                    drag.moved = true;
                                }
                            } else if let (Some(desktop), Some(hover)) =
                                (&this.desktop, &this.hover)
                            {
                                let moved_enough = prev_px.is_none_or(|(px0, py0)| {
                                    (px_pos.0 - px0).abs() >= 3 || (px_pos.1 - py0).abs() >= 3
                                });
                                if moved_enough {
                                    this.hover_depth = 0;
                                    hover.query_virtual_point(
                                        desktop.virtual_left + px_pos.0,
                                        desktop.virtual_top + px_pos.1,
                                    );
                                }
                            }
                            cx.notify();
                        }))
                        .on_mouse_down(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseDownEvent, window, cx| {
                                let px_pos = this.logical_to_px(event.position, window);
                                this.drag = Some(DragSelection {
                                    anchor_px: px_pos,
                                    current_px: px_pos,
                                    moved: false,
                                });
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        )
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|this, event: &MouseUpEvent, window, cx| {
                                let px_pos = this.logical_to_px(event.position, window);
                                if let Some(mut drag) = this.drag.take() {
                                    drag.current_px = px_pos;
                                    let target = if drag.moved {
                                        let rect = PixelRect::from_points(
                                            drag.anchor_px.0,
                                            drag.anchor_px.1,
                                            drag.current_px.0,
                                            drag.current_px.1,
                                        );
                                        (rect.width >= 2 && rect.height >= 2).then_some(rect)
                                    } else {
                                        this.hovered_rect()
                                    };
                                    if let Some(rect) = target {
                                        this.enter_editing(rect, window, cx);
                                    }
                                }
                                cx.stop_propagation();
                            }),
                        )
                        .on_mouse_down(
                            MouseButton::Right,
                            cx.listener(|this, _, _, cx| {
                                if this.drag.take().is_some() {
                                    cx.notify();
                                } else {
                                    crate::resident::finish(cx);
                                }
                                cx.stop_propagation();
                            }),
                        )
                        .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                            let levels = this.hover_level_count();
                            if levels > 1 && this.drag.is_none() {
                                let dy = match event.delta {
                                    ScrollDelta::Lines(p) => p.y,
                                    ScrollDelta::Pixels(p) => f32::from(p.y),
                                };
                                if dy > 0.0 && this.hover_depth + 1 < levels {
                                    this.hover_depth += 1;
                                    cx.notify();
                                } else if dy < 0.0 && this.hover_depth > 0 {
                                    this.hover_depth -= 1;
                                    cx.notify();
                                }
                            }
                            cx.stop_propagation();
                        })),
                )
            })
            // While dragging a selection resize handle in Editing mode, capture pointer moves
            // above CanvasView so inward drags are never intercepted by CanvasElement.
            .when(is_resizing, |el| {
                el.child(
                    div()
                        .id("resize-surface")
                        .absolute()
                        .inset_0()
                        .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                            let px_pos = this.logical_to_px(event.position, window);
                            this.apply_resize(px_pos, window, cx);
                            cx.stop_propagation();
                        }))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(|this, _, _, cx| {
                                this.resize = None;
                                cx.stop_propagation();
                                cx.notify();
                            }),
                        ),
                )
            })
            .when(!is_selecting && self.selection.is_some(), |el| {
                el.child(self.render_resize_handles(self.selection.unwrap(), scale, cx))
            })
            .when(is_selecting, |el| {
                if let (Some(desktop), Some(cursor_px), Some(cursor_logical)) =
                    (&self.desktop, self.cursor_px, self.cursor_logical)
                {
                    el.child(magnifier::render_magnifier(
                        desktop,
                        cursor_px,
                        cursor_logical,
                        viewport,
                        selection,
                    ))
                } else {
                    el
                }
            })
            .when(!is_selecting, |el| {
                el.child(self.render_toolbar(scale, viewport, cx))
            })
            .children(self.render_qr_panel(cx))
            .when_some(self.error.clone(), |el, err| {
                el.child(
                    div()
                        .absolute()
                        .top(px(16.0))
                        .left(px(16.0))
                        .px(px(12.0))
                        .py(px(8.0))
                        .rounded(px(6.0))
                        .bg(rgba(0x7f1d1df0))
                        .text_xs()
                        .text_color(rgb(0xfef2f2))
                        .child(err),
                )
            })
            .when_some(self.toast.as_ref().map(|(t, _)| t.clone()), |el, toast| {
                el.child(
                    div()
                        .absolute()
                        .bottom(px(18.0))
                        .left(px(18.0))
                        .px(px(10.0))
                        .py(px(6.0))
                        .rounded(px(6.0))
                        .bg(rgba(0x0f172ae8))
                        .border_1()
                        .border_color(rgb(0x38bdf8))
                        .text_xs()
                        .text_color(rgb(0xf8fafc))
                        .child(toast),
                )
            })
            .into_any_element()
    }
}
