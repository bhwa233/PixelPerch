//! Tint the existing input stroke on hover. The kit applies focus last.
use gpui_kit::component::ActiveTheme;
use gpui_kit::prelude::*;
use gpui_kit::*;

pub(crate) fn hover<S: 'static, T: Styled + IntoElement + 'static>(
    state: &Entity<S>,
    field: T,
) -> impl IntoElement + use<S, T> {
    HoverField {
        id: state.entity_id(),
        field,
    }
}

#[derive(IntoElement)]
struct HoverField<T: Styled + IntoElement + 'static> {
    id: EntityId,
    field: T,
}

impl<T: Styled + IntoElement + 'static> RenderOnce for HoverField<T> {
    fn render(mut self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let hovered = window.use_keyed_state(("field-hover", self.id), cx, |_, _| false);
        let stroke = cx.theme().foreground.opacity(0.32);
        let height = self.field.style().size.height;
        let field = self
            .field
            .when(*hovered.read(cx), |f| f.border_color(stroke));
        div()
            .id(("field-frame", self.id))
            .min_w_0()
            .when_some(height, |d, h| d.h(h))
            .on_hover(move |over, _, cx| {
                hovered.update(cx, |value, cx| {
                    *value = *over;
                    cx.notify();
                })
            })
            .child(field)
    }
}
