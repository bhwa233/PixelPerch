//! Shared surfaces for the settings, notes and desktop cards windows.
//! The Windows compositor supplies the real desktop behind the GPUI layers.
pub(crate) mod tasks;
use crate::settings::{HostSettings, ThemeMode};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable,
    input::{Input, InputState},
};
use gpui_kit::prelude::*;
use gpui_kit::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct IslandPalette {
    pub mode: ThemeMode,
    pub tint: Option<[u8; 3]>,
    pub accent: Option<[u8; 3]>,
    pub solid: bool,
}

impl Global for IslandPalette {}

fn followed(cfg: &HostSettings, cx: &App) -> Option<IslandPalette> {
    cx.try_global::<IslandPalette>()
        .copied()
        .filter(|_| cfg.follow_island)
}

pub(super) fn effective_appearance(cfg: &HostSettings, cx: &App) -> (ThemeMode, String) {
    let island = followed(cfg, cx);
    let mode = island.map_or(cfg.theme, |i| i.mode);
    let accent = island
        .and_then(|p| p.accent)
        .map(|[r, g, b]| format!("#{r:02X}{g:02X}{b:02X}"))
        .unwrap_or_else(|| cfg.accent_color.clone());
    (mode, accent)
}

fn glass_argb(dark: bool, opacity: u8, blur: bool, island: Option<IslandPalette>) -> u32 {
    let [r, g, b] =
        island
            .and_then(|p| p.tint)
            .unwrap_or(if dark { [28, 28, 30] } else { [247, 247, 251] });
    let alpha = if blur && !island.is_some_and(|p| p.solid) {
        ((u32::from(opacity.clamp(35, 100)) * 255 + 50) / 100) as u8
    } else {
        255
    };
    u32::from_be_bytes([alpha, r, g, b])
}

pub(super) fn material(dark: bool, cx: &App) -> u32 {
    let cfg = &cx.global::<super::HostState>().0;
    glass_argb(dark, cfg.window_opacity, cfg.window_blur, followed(cfg, cx))
}

#[derive(Clone, Copy)]
pub(crate) struct Glass {
    pub ink: Hsla,
    pub muted: Hsla,
    pub accent: Hsla,
    pub line: Hsla,
    pub hover: Hsla,
    pub selected: Hsla,
    pub panel: Hsla,
    pub popup: Hsla,
    pub chip: Hsla,
}

pub(crate) fn glass(cx: &App) -> Glass {
    let theme = cx.theme();
    let dark = theme.is_dark();
    let ink = theme.foreground;
    Glass {
        ink,
        muted: ink.opacity(if dark { 0.71 } else { 0.68 }),
        accent: theme.primary,
        line: ink.opacity(0.105),
        hover: ink.opacity(0.065),
        selected: ink.opacity(if dark { 0.14 } else { 0.09 }),
        panel: rgba(if dark { 0xffffff13 } else { 0xffffff94 }).into(),
        popup: rgba(if dark { 0x23232bfa } else { 0xfafafdfc }).into(),
        chip: ink.opacity(if dark { 0.085 } else { 0.055 }),
    }
}

pub(crate) fn search(state: &Entity<InputState>, cx: &App) -> Div {
    let g = glass(cx);
    div()
        .h(px(34.))
        .min_w_0()
        .rounded_full()
        .flex()
        .items_center()
        .bg(g.chip)
        .px_3()
        .gap_2()
        .child(
            Icon::new(IconName::Search)
                .size(px(14.))
                .text_color(g.muted),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .child(Input::new(state).appearance(false).cleanable(true).small()),
        )
}

pub(crate) fn dot(color: Hsla) -> Div {
    div().size(px(8.)).flex_shrink_0().rounded_full().bg(color)
}

// The palette order is persisted in note-capsules.json. Zero is un-tinted.
pub(super) const NOTE_TINTS: [u32; 5] =
    [0x4cd98a38, 0xf6b25240, 0x679af039, 0xb89afa39, 0xfa838b38];

pub(super) fn note_tint(index: u8) -> Option<Rgba> {
    NOTE_TINTS
        .get(usize::from(index.checked_sub(1)?))
        .copied()
        .map(rgba)
}

pub(super) fn note_dot(index: u8, category: &str, cx: &App) -> Hsla {
    note_tint(index)
        .map(|color| Hsla::from(color).alpha(1.))
        .unwrap_or_else(|| category_color(category, cx))
}

pub(crate) fn category_color(category: &str, cx: &App) -> Hsla {
    match category {
        "工作" | "Work" => rgb(0x679af0).into(),
        "生活" | "Life" => rgb(0x4cd98a).into(),
        "旅行" | "Travel" => cx.theme().primary,
        "" => cx.theme().muted_foreground,
        _ => {
            let colors = [0x679af0, 0x4cd98a, 0xf6ba65, 0xb89afa, 0xfa838b, 0x44c8ce];
            let hash = category
                .bytes()
                .fold(0usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
            rgb(colors[hash % colors.len()]).into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::prelude::v1::test;

    #[test]
    fn material_combines_local_opacity_with_island_ink_and_honors_solid() {
        let mut palette = IslandPalette {
            mode: ThemeMode::Dark,
            tint: Some([1, 2, 3]),
            accent: None,
            solid: false,
        };
        assert_eq!(glass_argb(true, 58, true, Some(palette)), 0x94010203);
        assert_eq!(glass_argb(true, 58, false, Some(palette)), 0xff010203);
        palette.solid = true;
        assert_eq!(glass_argb(true, 58, true, Some(palette)), 0xff010203);
        assert_eq!(glass_argb(true, 0, true, None), 0x591c1c1e);
    }
}
