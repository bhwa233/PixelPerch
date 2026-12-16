#include <windows.h>
#include <commctrl.h>
#include <dispatcherqueue.h>
#include <dwmapi.h>
#include <windows.ui.composition.interop.h>
#include <winrt/Windows.System.h>
#include <winrt/Windows.UI.Composition.Desktop.h>
#include <winrt/Windows.UI.ViewManagement.h>
#include <memory>
#include "GlassScene.h"

namespace pane_glass {
struct Host {
    HWND input;
    HWND visual{};
    Scene scene;
    comp::Desktop::DesktopWindowTarget target{nullptr};
    winrt::Windows::UI::ViewManagement::UISettings settings;
    bool dark{};

    explicit Host(HWND window) : input(window) {}
    ~Host() {
        target = nullptr;
        if (visual) DestroyWindow(visual);
    }
    void layout() {
        if (!IsWindowVisible(input) || IsIconic(input) || IsWindowCloaked()) {
            ShowWindow(visual, SW_HIDE);
            return;
        }
        RECT bounds{};
        POINT origin{};
        winrt::check_bool(GetClientRect(input, &bounds));
        winrt::check_bool(ClientToScreen(input, &origin));
        float scale = GetDpiForWindow(input) / 96.f;
        int pad = MulDiv(48, GetDpiForWindow(input), 96);
        scene.resize({bounds.right/scale,bounds.bottom/scale}, scale, 8.f);
        winrt::check_bool(SetWindowPos(visual,input,origin.x-pad,origin.y-pad,
            bounds.right+2*pad,bounds.bottom+MulDiv(112,GetDpiForWindow(input),96),
            SWP_NOACTIVATE|SWP_SHOWWINDOW|SWP_NOOWNERZORDER));
    }
    bool IsWindowCloaked() const {
        DWORD cloaked{};
        return SUCCEEDED(DwmGetWindowAttribute(input,DWMWA_CLOAKED,&cloaked,sizeof(cloaked))) && cloaked;
    }
    void appearance(bool value) {
        dark = value;
        scene.appearance(dark,settings.AdvancedEffectsEnabled());
    }
};

LRESULT CALLBACK host_proc(HWND hwnd,UINT msg,WPARAM wp,LPARAM lp,UINT_PTR id,DWORD_PTR data) {
    auto h = reinterpret_cast<Host*>(data);
    if (msg == WM_NCDESTROY) {
        RemoveWindowSubclass(hwnd,host_proc,id);
        delete h;
        return DefSubclassProc(hwnd,msg,wp,lp);
    }
    auto result = DefSubclassProc(hwnd,msg,wp,lp);
    DWORD_PTR current{};
    if (!GetWindowSubclass(hwnd,host_proc,id,&current)) return result;
    try {
        if (msg == WM_WINDOWPOSCHANGED || msg == WM_SHOWWINDOW || msg == WM_DPICHANGED) h->layout();
        if (msg == WM_SETTINGCHANGE) h->appearance(h->dark);
    } catch (winrt::hresult_error const& e) { OutputDebugStringW(e.message().c_str()); }
    return result;
}
}

extern "C" HRESULT pane_glass_attach(HWND input,bool dark) noexcept {
    using namespace pane_glass;
    try {
        DWORD_PTR data{};
        if (GetWindowSubclass(input,host_proc,1,&data)) {
            reinterpret_cast<Host*>(data)->appearance(dark);
            return S_OK;
        }
        static thread_local winrt::Windows::System::DispatcherQueueController controller{nullptr};
        if (!winrt::Windows::System::DispatcherQueue::GetForCurrentThread()) {
            DispatcherQueueOptions options{sizeof(DispatcherQueueOptions),DQTYPE_THREAD_CURRENT,DQTAT_COM_NONE};
            winrt::check_hresult(CreateDispatcherQueueController(options,reinterpret_cast<ABI::Windows::System::IDispatcherQueueController**>(winrt::put_abi(controller))));
        }
        auto host = std::make_unique<Host>(input);
        host->visual = CreateWindowExW(WS_EX_LAYERED|WS_EX_TRANSPARENT|WS_EX_NOACTIVATE|WS_EX_TOOLWINDOW|WS_EX_NOREDIRECTIONBITMAP,
            L"STATIC",L"spark233 Glass",WS_POPUP,0,0,0,0,nullptr,nullptr,GetModuleHandleW(nullptr),nullptr);
        winrt::check_bool(host->visual != nullptr);
        winrt::check_bool(SetLayeredWindowAttributes(host->visual,0,255,LWA_ALPHA));
        // Scene owns the rounded edge, highlight and shadow for both windows.
        DWM_WINDOW_CORNER_PREFERENCE corner = DWMWCP_DONOTROUND;
        COLORREF border = DWMWA_COLOR_NONE;
        for (HWND hwnd : {host->visual,input}) {
            winrt::check_hresult(DwmSetWindowAttribute(hwnd,DWMWA_WINDOW_CORNER_PREFERENCE,&corner,sizeof(corner)));
            winrt::check_hresult(DwmSetWindowAttribute(hwnd,DWMWA_BORDER_COLOR,&border,sizeof(border)));
        }
        // The active content window still draws an accent line with DWMWA_COLOR_NONE.
        DWMNCRENDERINGPOLICY policy = DWMNCRP_DISABLED;
        winrt::check_hresult(DwmSetWindowAttribute(input,DWMWA_NCRENDERING_POLICY,&policy,sizeof(policy)));
        BOOL enable=TRUE;
        winrt::check_hresult(DwmSetWindowAttribute(host->visual,DWMWA_USE_HOSTBACKDROPBRUSH,&enable,sizeof(enable)));
        auto interop=host->scene.c.as<ABI::Windows::UI::Composition::Desktop::ICompositorDesktopInterop>();
        winrt::check_hresult(interop->CreateDesktopWindowTarget(host->visual,false,reinterpret_cast<ABI::Windows::UI::Composition::Desktop::IDesktopWindowTarget**>(winrt::put_abi(host->target))));
        host->target.Root(host->scene.root);
        host->appearance(dark);
        host->layout();
        winrt::check_bool(SetWindowSubclass(input,host_proc,1,reinterpret_cast<DWORD_PTR>(host.get())));
        host.release();
        return S_OK;
    } catch (...) { return winrt::to_hresult(); }
}
