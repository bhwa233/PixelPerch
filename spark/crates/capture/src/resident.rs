//! The host owns both pipes. Only a session request can start desktop capture.
use super::*;
use std::io::{BufRead, Write};
use std::time::Instant;
use windows::Win32::UI::WindowsAndMessaging::{SW_HIDE, ShowWindow};

struct Idle;
impl Render for Idle {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().bg(rgb(0))
    }
}

struct Engine {
    window: AnyWindowHandle,
    active: bool,
}
impl Global for Engine {}

fn signal(msg: &str) {
    let mut out = std::io::stdout().lock();
    if out
        .write_all(match msg {
            "ready" => b"R",
            "done" => b"D",
            "shown" => b"S",
            _ => b"E",
        })
        .and_then(|_| out.flush())
        .is_err()
    {
        std::process::exit(0);
    }
}

// Standalone and edit-pin sessions keep their original one-shot lifetime.
pub fn finish(cx: &mut App) {
    if !cx.has_global::<Engine>() {
        cx.quit();
        return;
    }
    let engine = cx.global_mut::<Engine>();
    if !std::mem::take(&mut engine.active) {
        return;
    }
    let handle = engine.window;
    cx.defer(move |cx| {
        if handle
            .update(cx, |_, window, cx| {
                if let Some(hwnd) = window_win32::hwnd_from_window(window) {
                    unsafe {
                        let _ = ShowWindow(hwnd, SW_HIDE);
                    }
                }
                window.replace_root(cx, |_, _| Idle);
                // Replace the previous frame before the next ShowWindow.
                window.draw(cx).clear(cx);
                window.refresh();
            })
            .is_err()
        {
            cx.quit();
            return;
        }
        signal("done");
    });
}

fn start(config: SessionConfig, cx: &mut App) -> anyhow::Result<()> {
    let started = Instant::now();
    let desktop = CapturedDesktop::capture()?;
    let captured = started.elapsed();
    let (x, y, w, h) = (
        desktop.virtual_left,
        desktop.virtual_top,
        desktop.virtual_width,
        desktop.virtual_height,
    );
    let hover = HoverRegionWorker::start(x, y, w, h);
    let handle = cx.global::<Engine>().window;
    handle.update(cx, |_, window, cx| {
        let hwnd = window_win32::hwnd_from_window(window).expect("Win32 overlay");
        window_win32::prepare_fullscreen_overlay(hwnd, x, y, w as i32, h as i32);
        window.bounds_changed(cx);
        window.replace_root(cx, |window, cx| {
            CaptureApp::new(
                config,
                StartupSource::Desktop { desktop, hover },
                Some(hwnd),
                window,
                cx,
            )
        });
        window.draw(cx).clear(cx);
        window.refresh();
        window_win32::show_and_activate_overlay(hwnd);
    })?;
    eprintln!(
        "capture: desktop={}ms scene_ready={}ms",
        captured.as_millis(),
        started.elapsed().as_millis()
    );
    signal("shown");
    Ok(())
}

pub fn run() {
    let (tx, rx) = async_channel::bounded(1);
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let Ok(args) = serde_json::from_str::<Vec<String>>(&line) else {
                break;
            };
            if tx.send_blocking(args).is_err() {
                break;
            }
        }
    });
    gpui_platform::application().run(move |cx| {
        let options = WindowOptions {
            titlebar: None,
            show: false,
            focus: false,
            is_movable: false,
            is_resizable: true,
            window_bounds: Some(WindowBounds::Windowed(Bounds {
                origin: point(px(0.), px(0.)),
                size: size(px(800.), px(600.)),
            })),
            ..Default::default()
        };
        let handle = cx
            .open_window(options, |window, cx| {
                window.on_window_should_close(cx, |_, cx| {
                    finish(cx);
                    false
                });
                cx.new(|_| Idle)
            })
            .expect("create hidden capture surface");
        cx.set_global(Engine {
            window: handle.into(),
            active: false,
        });
        signal("ready");
        cx.spawn(async move |cx| {
            while let Ok(args) = rx.recv().await {
                cx.update(|cx| {
                    if cx.global::<Engine>().active {
                        return;
                    }
                    let Ok(config) = SessionConfig::from_args(args) else {
                        signal("error");
                        return;
                    };
                    if config.edit_pin || config.host_session().is_none() {
                        signal("error");
                        return;
                    }
                    if config.cancel_requested() {
                        signal("done");
                        return;
                    }
                    cx.global_mut::<Engine>().active = true;
                    if start(config, cx).is_err() {
                        cx.global_mut::<Engine>().active = false;
                        signal("error");
                    }
                });
            }
            cx.update(|cx| cx.quit());
        })
        .detach();
    });
}
