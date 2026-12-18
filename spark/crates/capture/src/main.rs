#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod editor;
mod magnifier;
mod qr;
mod scroll;
mod session;
mod resident;
mod window_win32;

use capture::{CapturedDesktop, HoverRegionWorker};
use editor::{CaptureApp, StartupSource};
use gpui::*;
use session::SessionConfig;

fn main() {
    snow_ui_selector::enable_high_dpi_support();

    if std::env::args().nth(1).as_deref() == Some("--resident") {
        return resident::run();
    }

    let config = match SessionConfig::from_args(std::env::args().skip(1)) {
        Ok(config) => config,
        Err(error) => {
            eprintln!("Invalid capture arguments: {error:#}");
            std::process::exit(2);
        }
    };

    if config.cancel_requested() {
        return;
    }

    let startup = if config.edit_pin {
        match config.load_edit_pin() {
            Ok(input) => StartupSource::EditPin(Box::new(input)),
            Err(error) => {
                eprintln!("Failed to load edit-pin session: {error:#}");
                std::process::exit(1);
            }
        }
    } else {
        // Capture full virtual desktop and snapshot UIA windows BEFORE opening our overlay window
        // so the overlay itself is never captured or hit-tested.
        let desktop = match CapturedDesktop::capture() {
            Ok(desktop) => desktop,
            Err(error) => {
                eprintln!("Failed to capture desktop: {error:#}");
                std::process::exit(1);
            }
        };
        let hover = HoverRegionWorker::start(
            desktop.virtual_left,
            desktop.virtual_top,
            desktop.virtual_width,
            desktop.virtual_height,
        );
        StartupSource::Desktop { desktop, hover }
    };

    let overlay_rect = match &startup {
        StartupSource::Desktop { desktop, .. } => Some((
            desktop.virtual_left,
            desktop.virtual_top,
            desktop.virtual_width as i32,
            desktop.virtual_height as i32,
        )),
        StartupSource::EditPin(_) => None,
    };

    let edit_size = match &startup {
        StartupSource::EditPin(input) => Some((
            (input.width as f32 + 96.0).clamp(760.0, 1440.0),
            (input.height as f32 + 150.0).clamp(540.0, 960.0),
        )),
        StartupSource::Desktop { .. } => None,
    };

    let mut startup_slot = Some(startup);

    gpui_platform::application().run(move |cx| {
        cx.on_window_closed(|cx, _| {
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();

        let startup = startup_slot.take().expect("startup source available once");
        let options = if let Some((w, h)) = edit_size {
            let bounds = Bounds::centered(None, size(px(w), px(h)), cx);
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                titlebar: Some(TitlebarOptions {
                    title: Some("编辑截图".into()),
                    ..Default::default()
                }),
                window_min_size: Some(size(px(640.0), px(420.0))),
                ..Default::default()
            }
        } else {
            WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds {
                    origin: point(px(0.0), px(0.0)),
                    size: size(px(800.0), px(600.0)),
                })),
                titlebar: None,
                is_movable: false,
                is_resizable: true,
                ..Default::default()
            }
        };

        let config_for_window = config.clone();
        let mut captured_hwnd = None;
        let _ = cx.open_window(options, |window, cx| {
            let hwnd = window_win32::hwnd_from_window(window);
            captured_hwnd = hwnd;
            cx.new(|cx| CaptureApp::new(config_for_window, startup, hwnd, window, cx))
        });
        cx.activate(true);
        if let (Some(hwnd), Some((x, y, w, h))) = (captured_hwnd, overlay_rect) {
            window_win32::configure_fullscreen_overlay(hwnd, x, y, w, h);
        }
    });
}
