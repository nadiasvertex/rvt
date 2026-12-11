//! The ctx app: one window with the project sidebar, the home view, each project's workspace of
//! tabs and the project panel.

mod bridge;
mod commands;
mod dialogs;
mod file;
mod icons;
mod keys;
mod note;
mod palette;
mod plan;
mod pty;
mod review;
mod root;
mod snapshot;
mod tabs;
mod text;
mod theme;
mod view;
mod workspace;

use anyhow::Result;
use gpui_kit::*;
use objc2::{AnyThread, MainThreadMarker};
use objc2_app_kit::{NSApplication, NSImage};
use objc2_foundation::NSData;

use root::{
    AddItem, NewProject, OpenPalette, Root, Settings, TogglePanel, ToggleSidebar, WaitOnTab,
};
use workspace::{CloseTab, NewBriefedClaude, NewClaude, NewTerminal, NextTab, PreviousTab};

actions!(ctx, [Quit]);

pub fn run() -> Result<i32> {
    // Without a config the app still shows the store, and the first run writes one to fill in.
    let config = match ctx_core::config::load() {
        Ok(c) => Some(c),
        Err(e) => {
            eprintln!("ctx: {e:#}");
            None
        }
    };
    let mut config = Some(config);
    gpui_kit::application()
        .with_assets(icons::AppAssets)
        .run(move |cx: &mut App| {
            gpui_kit::init(cx);
            set_dock_icon();
            // Programs in the terminals and the watcher keep running at full speed while the window
            // is hidden. The Mac may still sleep when idle. The activity lasts until the app quits.
            std::mem::forget(
                cx.background_executor()
                    .prevent_app_nap("Terminals and the watcher run in the background"),
            );
            cx.bind_keys([
                KeyBinding::new("cmd-q", Quit, None),
                KeyBinding::new("cmd-,", Settings, None),
                KeyBinding::new("cmd-i", TogglePanel, None),
                KeyBinding::new("cmd-b", ToggleSidebar, None),
                KeyBinding::new("cmd-n", NewProject, None),
                KeyBinding::new("cmd-k", OpenPalette, None),
                KeyBinding::new("cmd-t", NewTerminal, None),
                KeyBinding::new("cmd-shift-t", NewClaude, None),
                KeyBinding::new("cmd-shift-a", AddItem, None),
                KeyBinding::new("cmd-shift-c", NewBriefedClaude, None),
                KeyBinding::new("cmd-w", CloseTab, None),
                KeyBinding::new("cmd-shift-w", WaitOnTab, None),
                KeyBinding::new("cmd-shift-]", NextTab, None),
                KeyBinding::new("cmd-shift-[", PreviousTab, None),
                KeyBinding::new("cmd-enter", dialogs::Confirm, Some("Dialog")),
            ]);
            cx.on_action(|_: &Quit, cx| cx.quit());
            cx.set_menus([Menu {
                name: "ctx".into(),
                items: vec![
                    MenuItem::action("Settings…", Settings),
                    MenuItem::separator(),
                    MenuItem::action("Quit ctx", Quit),
                ],
                disabled: false,
            }]);
            cx.on_window_closed(|cx, _| cx.quit()).detach();
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                    None,
                    size(px(1280.0), px(800.0)),
                    cx,
                ))),
                titlebar: Some(TitlebarOptions {
                    title: Some("ctx".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(14.0), px(13.0))),
                }),
                ..Default::default()
            };
            let config = config.take().expect("the app starts once");
            // The component library's root holds what its text inputs need.
            let opened = gpui_kit::open_window(options, cx, |window, cx| {
                let root = cx.new(|cx| Root::new(config, window, cx));
                cx.new(|cx| gpui_kit::component::Root::new(root, window, cx))
            });
            cx.spawn(async move |cx| {
                if let Err(e) = opened.await {
                    eprintln!("ctx: could not open a window: {e:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
            cx.activate(true);
        });
    Ok(0)
}

/// Sets the Dock icon when ctx runs as a standalone executable.
fn set_dock_icon() {
    let main_thread = MainThreadMarker::new().expect("GPUI starts the app on the main thread");
    let data = NSData::with_bytes(include_bytes!("../../assets/ctx-gathered-threads.png"));
    let Some(icon) = NSImage::initWithData(NSImage::alloc(), &data) else {
        eprintln!("ctx: could not load the embedded Dock icon");
        return;
    };
    let application = NSApplication::sharedApplication(main_thread);
    // SAFETY: AppKit receives a non-null image on the main thread.
    unsafe { application.setApplicationIconImage(Some(&icon)) };
}
