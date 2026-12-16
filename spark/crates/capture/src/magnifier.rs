use gpui::{prelude::*, *};

use crate::capture::{CapturedDesktop, PixelRect};

const GRID_RADIUS: i32 = 5; // 11x11 pixels
const CELL_PX: f32 = 12.0;

pub fn format_hex(pixel: [u8; 4]) -> String {
    format!("#{:02X}{:02X}{:02X}", pixel[0], pixel[1], pixel[2])
}

pub fn format_rgb(pixel: [u8; 4]) -> String {
    format!("rgb({}, {}, {})", pixel[0], pixel[1], pixel[2])
}

/// Renders a crisp 11×11 pixel magnifier and color picker HUD near the cursor.
pub fn render_magnifier(
    desktop: &CapturedDesktop,
    cursor_px: (i32, i32),
    cursor_logical: Point<Pixels>,
    viewport_logical: Size<Pixels>,
    selection: Option<PixelRect>,
) -> impl IntoElement {
    let (cx_px, cy_px) = cursor_px;
    let center_pixel = desktop.pixel_at(cx_px, cy_px).unwrap_or([0, 0, 0, 255]);
    let hex = format_hex(center_pixel);
    let rgb_text = format_rgb(center_pixel);
    let center_rgb_u32 = ((center_pixel[0] as u32) << 16)
        | ((center_pixel[1] as u32) << 8)
        | (center_pixel[2] as u32);

    let panel_w = 152.0_f32;
    let panel_h = 204.0_f32;
    let offset = 20.0_f32;
    let mx = f32::from(cursor_logical.x);
    let my = f32::from(cursor_logical.y);
    let vw = f32::from(viewport_logical.width);
    let vh = f32::from(viewport_logical.height);

    let left = if mx + offset + panel_w <= vw - 8.0 {
        mx + offset
    } else {
        (mx - offset - panel_w).max(8.0)
    };
    let top = if my + offset + panel_h <= vh - 8.0 {
        my + offset
    } else {
        (my - offset - panel_h).max(8.0)
    };

    let mut rows = div()
        .flex()
        .flex_col()
        .border_1()
        .border_color(rgb(0x475569))
        .overflow_hidden();

    for dy in -GRID_RADIUS..=GRID_RADIUS {
        let mut row = div().flex().flex_row();
        for dx in -GRID_RADIUS..=GRID_RADIUS {
            let p = desktop
                .pixel_at(cx_px + dx, cy_px + dy)
                .unwrap_or([15, 23, 42, 255]);
            let color = ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | (p[2] as u32);
            let is_center = dx == 0 && dy == 0;
            let mut cell = div().w(px(CELL_PX)).h(px(CELL_PX)).bg(rgb(color));
            if is_center {
                cell = cell.border_1().border_color(rgb(0x38bdf8));
            }
            row = row.child(cell);
        }
        rows = rows.child(row);
    }

    let size_line = match selection {
        Some(rect) => format!("{} × {}", rect.width, rect.height),
        None => format!(
            "({}, {})",
            desktop.virtual_left + cx_px,
            desktop.virtual_top + cy_px
        ),
    };

    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .w(px(panel_w))
        .p(px(8.0))
        .rounded(px(8.0))
        .bg(rgba(0x0f172ae8))
        .border_1()
        .border_color(rgb(0x334155))
        .shadow_lg()
        .flex()
        .flex_col()
        .gap(px(6.0))
        .text_xs()
        .text_color(rgb(0xf1f5f9))
        .child(div().flex().justify_center().child(rows))
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(size_line))
                .child(
                    div()
                        .w(px(14.0))
                        .h(px(14.0))
                        .rounded(px(3.0))
                        .bg(rgb(center_rgb_u32))
                        .border_1()
                        .border_color(rgb(0x94a3b8)),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .text_color(rgb(0x38bdf8))
                .child(hex)
                .child(div().text_color(rgb(0x94a3b8)).child("C 复制")),
        )
        .child(div().text_color(rgb(0x94a3b8)).child(rgb_text))
}
