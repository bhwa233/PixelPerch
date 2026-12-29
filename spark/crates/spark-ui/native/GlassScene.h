#pragma once
#include <winrt/Windows.Foundation.Collections.h>
#include <winrt/Windows.Graphics.Effects.h>
#include <winrt/Windows.UI.Composition.h>
#include <cmath>

extern "C" HRESULT __stdcall CreateSaturation(void*, float, int, void**) noexcept;

namespace pane_glass {
namespace comp = winrt::Windows::UI::Composition;
using winrt::Windows::Foundation::Numerics::float2;
using winrt::Windows::UI::Color;

// Same bottom-to-top visual order and DIP coordinates as Pane's SceneB.
struct Scene {
    comp::Compositor c;
    comp::ContainerVisual root = c.CreateContainerVisual();
    comp::CompositionRoundedRectangleGeometry mask = c.CreateRoundedRectangleGeometry();
    comp::ShapeVisual mask_visual = c.CreateShapeVisual();
    comp::CompositionVisualSurface mask_surface = c.CreateVisualSurface();
    comp::SpriteVisual shadows[2] = {c.CreateSpriteVisual(), c.CreateSpriteVisual()};
    comp::CompositionRoundedRectangleGeometry clip = c.CreateRoundedRectangleGeometry();
    comp::SpriteVisual material = c.CreateSpriteVisual();
    comp::SpriteVisual luminosity = c.CreateSpriteVisual();
    comp::SpriteVisual tint = c.CreateSpriteVisual();
    comp::ShapeVisual edges = c.CreateShapeVisual();
    comp::CompositionRoundedRectangleGeometry outer = c.CreateRoundedRectangleGeometry();
    comp::CompositionRoundedRectangleGeometry inner = c.CreateRoundedRectangleGeometry();
    comp::CompositionColorBrush outer_color = c.CreateColorBrush();
    comp::CompositionLinearGradientBrush highlight = c.CreateLinearGradientBrush();

    Scene() {
        auto shape = c.CreateSpriteShape(mask);
        shape.FillBrush(c.CreateColorBrush({255,255,255,255}));
        mask_visual.Shapes().Append(shape);
        mask_surface.SourceVisual(mask_visual);
        auto brush = c.CreateSurfaceBrush(mask_surface);
        for (int i = 0; i < 2; ++i) {
            auto shadow = c.CreateDropShadow();
            shadow.Mask(brush);
            shadow.Color({255,0,0,0});
            shadow.BlurRadius(i == 0 ? 64.f * .7f : 8.f);
            shadow.Offset({0, i == 0 ? 24.f * .7f : 2.f, 0});
            shadow.Opacity((i == 0 ? .32f : .12f) * .7f);
            shadows[i].Shadow(shadow);
            shadows[i].Offset({48,48,0});
            root.Children().InsertAtTop(shadows[i]);
        }
        for (auto layer : {material, luminosity, tint}) {
            layer.Clip(c.CreateGeometricClip(clip));
            layer.Offset({48,48,0});
            root.Children().InsertAtTop(layer);
        }
        auto outline = c.CreateSpriteShape(outer);
        outline.StrokeThickness(1);
        outline.StrokeBrush(outer_color);
        edges.Shapes().Append(outline);
        outer.Offset({-.5f,-.5f});
        inner.Offset({.5f,.5f});
        auto inset = c.CreateSpriteShape(inner);
        inset.StrokeThickness(1);
        highlight.StartPoint({0,0});
        highlight.EndPoint({0,1});
        for (float stop : {0.f,.3f,.7f,1.f})
            highlight.ColorStops().Append(c.CreateColorGradientStop(stop, {0,255,255,255}));
        inset.StrokeBrush(highlight);
        edges.Shapes().Append(inset);
        edges.Offset({48,48,0});
        root.Children().InsertAtTop(edges);
    }

    void appearance(bool dark, bool advanced_effects, uint32_t glass) {
        // Zero retains the original material on non-Perch windows.
        const auto opacity = static_cast<uint8_t>(glass >> 24);
        const auto ink = Color{opacity, static_cast<uint8_t>(glass >> 16),
                               static_cast<uint8_t>(glass >> 8), static_cast<uint8_t>(glass)};
        advanced_effects = advanced_effects && opacity != 255;
        if (advanced_effects) {
            comp::CompositionEffectSourceParameter backdrop(L"Backdrop");
            winrt::Windows::Graphics::Effects::IGraphicsEffect effect{nullptr};
            auto source = backdrop.as<winrt::Windows::Graphics::Effects::IGraphicsEffectSource>();
            winrt::check_hresult(CreateSaturation(winrt::get_abi(source), 1.6f, 0, winrt::put_abi(effect)));
            auto brush = c.CreateEffectFactory(effect).CreateBrush();
            brush.SetSourceParameter(L"Backdrop", c.CreateHostBackdropBrush());
            material.Brush(brush);
        } else {
            material.Brush(c.CreateColorBrush(glass ? Color{255,ink.R,ink.G,ink.B}
                                                : dark ? Color{255,22,22,25} : Color{255,249,249,250}));
        }
        luminosity.Brush(c.CreateColorBrush(dark ? Color{97,10,10,12} : Color{97,255,255,255}));
        tint.Brush(c.CreateColorBrush(glass ? ink : dark ? Color{107,28,28,32} : Color{107,246,246,248}));
        luminosity.IsVisible(advanced_effects && !glass);
        tint.IsVisible(advanced_effects);
        outer_color.Color({static_cast<uint8_t>(dark ? 0 : 18),0,0,0});
        const float dark_strength[] = {1,.6f,.45f,.65f}, light_strength[] = {1,.3f,.1f,.45f};
        for (unsigned i = 0; i < 4; ++i) {
            auto alpha = 255.f * .7f * (dark ? .22f * dark_strength[i] : .75f * light_strength[i]);
            highlight.ColorStops().GetAt(i).Color({static_cast<uint8_t>(std::lround(alpha)),255,255,255});
        }
    }

    void resize(float2 size, float dpi, float radius) {
        root.Scale({dpi,dpi,1});
        root.Size({size.x+96,size.y+112});
        mask.Size(size);
        mask.CornerRadius({radius,radius});
        mask_visual.Size(size);
        mask_surface.SourceSize(size);
        clip.Size(size);
        clip.CornerRadius({radius,radius});
        for (auto layer : {shadows[0],shadows[1],material,luminosity,tint}) layer.Size(size);
        edges.Size({size.x+2,size.y+2});
        outer.Size({size.x+1,size.y+1});
        inner.Size({size.x-1,size.y-1});
        outer.CornerRadius({radius+.5f,radius+.5f});
        inner.CornerRadius({radius-.5f,radius-.5f});
    }
};
}
