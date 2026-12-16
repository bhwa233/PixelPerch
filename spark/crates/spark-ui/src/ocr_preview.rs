use crate::ocr::Recognition;
use gpui_kit::*;
use std::{cell::Cell, rc::Rc};

pub struct OcrPreview {
    projection: Rc<Cell<Bounds<Pixels>>>,
    zoom: f32,
    pan: Rc<Cell<Point<Pixels>>>,
    pan_limit: Rc<Cell<Point<Pixels>>>,
    pointer: Option<Point<Pixels>>,
    selection: Option<(usize, usize)>,
}

impl Default for OcrPreview {
    fn default() -> Self {
        Self {
            projection: Rc::default(),
            zoom: 1.,
            pan: Rc::default(),
            pan_limit: Rc::default(),
            pointer: None,
            selection: None,
        }
    }
}

impl OcrPreview {
    pub fn selection(&self) -> Option<(usize, usize)> {
        self.selection.map(|(a, b)| (a.min(b), a.max(b)))
    }

    pub fn zoom_out(&mut self) {
        self.set_zoom(self.zoom / 1.5);
    }

    pub fn zoom_in(&mut self) {
        self.set_zoom(self.zoom * 1.5);
    }

    pub fn fit(&mut self) {
        self.set_zoom(1.);
    }

    fn set_zoom(&mut self, scale: f32) {
        // Match the original OCR viewer's 1x fit to 4x magnification range.
        let next = scale.clamp(1., 4.);
        self.pan.set(if next == 1. {
            Point::default()
        } else {
            self.pan.get() * (next / self.zoom)
        });
        self.zoom = next;
    }

    fn hit(&self, result: &Recognition, position: Point<Pixels>) -> Option<usize> {
        let bounds = self.projection.get();
        result
            .lines
            .iter()
            .flat_map(|line| &line.fragments)
            .position(|word| Self::word_bounds(bounds, word.rect).contains(&position))
    }

    pub fn select(&mut self, result: &Recognition, position: Point<Pixels>, extend: bool) {
        if let Some(index) = self.hit(result, position) {
            let anchor = self.selection.filter(|_| extend).map_or(index, |(a, _)| a);
            self.selection = Some((anchor, index));
        } else if !extend {
            self.selection = None;
        }
    }

    pub fn press_pan(&mut self, position: Point<Pixels>) {
        self.pointer = Some(position);
    }

    pub fn drag(&mut self, result: &Recognition, event: &MouseMoveEvent) -> bool {
        match event.pressed_button {
            Some(MouseButton::Middle) => {
                if let Some(previous) = self.pointer.replace(event.position) {
                    // Discard movement past the visible edge so reversing takes effect immediately.
                    let limit = self.pan_limit.get();
                    let pan =
                        (self.pan.get() + event.position - previous).clamp(&(limit * -1.), &limit);
                    self.pan.set(pan);
                    return true;
                }
            }
            Some(MouseButton::Left) => {
                if let Some((anchor, old)) = self.selection
                    && let Some(index) = self.hit(result, event.position)
                    && index != old
                {
                    self.selection = Some((anchor, index));
                    return true;
                }
            }
            _ => self.pointer = None,
        }
        false
    }

    pub fn surface(
        &self,
        result: &Recognition,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let rendered = result.image.clone().use_render_image(window, cx);
        let projection = self.projection.clone();
        let zoom = self.zoom;
        let pan = self.pan.clone();
        let pan_limit = self.pan_limit.clone();
        let marked: Vec<_> = self
            .selection()
            .into_iter()
            .flat_map(|(first, last)| {
                result
                    .lines
                    .iter()
                    .flat_map(|line| &line.fragments)
                    .skip(first)
                    .take(last - first + 1)
                    .map(|word| word.rect)
            })
            .collect();
        canvas(
            move |viewport, _, _| {
                let picture = rendered?;
                let source = picture.size(0);
                let width = source.width.0 as f32;
                let height = source.height.0 as f32;
                let scale = (f32::from(viewport.size.width) / width)
                    .min(f32::from(viewport.size.height) / height)
                    * zoom;
                let size = size(px(width * scale), px(height * scale));
                let limit = point(
                    ((size.width - viewport.size.width) / 2.).max(px(0.)),
                    ((size.height - viewport.size.height) / 2.).max(px(0.)),
                );
                pan_limit.set(limit);
                let offset = pan.get().clamp(&(limit * -1.), &limit);
                pan.set(offset);
                let origin = viewport.origin
                    + point(
                        (viewport.size.width - size.width) / 2.,
                        (viewport.size.height - size.height) / 2.,
                    )
                    + offset;
                let bounds = Bounds { origin, size };
                projection.set(bounds);
                Some((picture, bounds))
            },
            move |viewport, image, window, _| {
                if let Some((picture, bounds)) = image {
                    window.with_content_mask(Some(ContentMask { bounds: viewport }), |window| {
                        let _ =
                            window.paint_image(viewport, bounds, (0.).into(), picture, 0, false);
                        for rect in marked {
                            window.paint_quad(fill(
                                Self::word_bounds(bounds, rect),
                                rgba(0x2979ff66),
                            ));
                        }
                    });
                }
            },
        )
        .size_full()
    }

    fn word_bounds(bounds: Bounds<Pixels>, [x, y, width, height]: [f32; 4]) -> Bounds<Pixels> {
        Bounds {
            origin: bounds.origin + point(bounds.size.width * x, bounds.size.height * y),
            size: size(bounds.size.width * width, bounds.size.height * height),
        }
    }
}
