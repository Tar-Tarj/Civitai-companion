#![windows_subsystem = "windows"]

use slint::{
    ComponentHandle, Model, VecModel,
    winit_030::{
        EventResult, WinitWindowAccessor,
        winit::window::{ResizeDirection, WindowButtons},
        winit::{
            event::{ElementState, MouseButton, MouseScrollDelta, WindowEvent},
            keyboard::{Key, KeyCode, ModifiersState, NamedKey, PhysicalKey},
        },
    },
};
use std::rc::Rc;
use tray_icon::{
    TrayIconBuilder,
    menu::{Menu, MenuEvent, MenuItem},
};

#[allow(dead_code)]
#[path = "../../../src-tauri/src/audio.rs"]
mod audio;
#[path = "../../../src-tauri/src/badge_icon.rs"]
mod badge_icon;
mod badges;
#[allow(dead_code)]
#[path = "../../../src-tauri/src/civitai.rs"]
mod civitai;
#[allow(dead_code)]
#[path = "../../../src-tauri/src/commands.rs"]
mod commands;
#[allow(dead_code)]
#[path = "../../../src-tauri/src/credentials.rs"]
mod credentials;
mod demo;
#[allow(dead_code)]
#[path = "../../../src-tauri/src/error.rs"]
mod error;
mod feed;
mod live;
#[allow(dead_code)]
#[path = "../../../src-tauri/src/media.rs"]
mod media;
mod pictures;
#[allow(dead_code)]
#[path = "../../../src-tauri/src/security.rs"]
mod security;
#[allow(dead_code)]
#[path = "../../../src-tauri/src/storage.rs"]
mod storage;
#[allow(dead_code)]
#[path = "../../../src-tauri/src/sync.rs"]
mod sync;
#[allow(dead_code)]
#[path = "../../../src-tauri/src/update.rs"]
mod update;
mod view;
#[path = "../../../src-tauri/src/window_size.rs"]
mod window_size;

#[allow(dead_code)]
#[path = "../../../src-tauri/src/model.rs"]
mod model;

slint::slint! { #[edition = "1.19"] export { Companion, Entry, OptionRow, PermissionRow } from "ui.slint"; }

use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, WPARAM},
    UI::{
        Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass},
        WindowsAndMessaging::{WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NCDESTROY},
    },
};

thread_local! {
    static TRAY_UI: std::cell::OnceCell<slint::Weak<Companion>> = const { std::cell::OnceCell::new() };
}

// tray-icon 0.24.2 discards clicks when the icon rectangle is unavailable.
// Subclass its own HWND so both sent and posted callbacks reach us.
unsafe extern "system" fn tray_click(
    hwnd: HWND,
    msg: u32,
    w: WPARAM,
    l: LPARAM,
    id: usize,
    _: usize,
) -> LRESULT {
    const TRAY_CALLBACK: u32 = 6002;
    if msg == TRAY_CALLBACK && matches!(l.0 as u32 & 0xffff, WM_LBUTTONUP | WM_LBUTTONDBLCLK) {
        TRAY_UI.with(|target| {
            if let Some(weak) = target.get() {
                let _ = weak.upgrade_in_event_loop(|ui| show(&ui));
            }
        });
        return LRESULT(0);
    }
    // Forward all other events, including the context menu, to the original handler.
    unsafe {
        if msg == WM_NCDESTROY {
            let _ = RemoveWindowSubclass(hwnd, Some(tray_click), id);
        }
        DefSubclassProc(hwnd, msg, w, l)
    }
}

fn show(ui: &Companion) {
    let needs_restore = !ui.window().is_visible() || ui.window().is_minimized();
    if needs_restore && ui.show().is_err() {
        eprintln!("Could not open Civitai Companion.");
        let _ = slint::quit_event_loop();
        return;
    }
    ui.window().set_minimized(false);
    ui.window().with_winit_window(|window| {
        window.set_enabled_buttons(WindowButtons::CLOSE | WindowButtons::MINIMIZE);
        window.focus_window();
    });
    if needs_restore {
        ui.invoke_action("shown".into(), "".into());
    }
}

fn fill(ui: &Companion, snapshot: &model::AppSnapshot) {
    let items = &snapshot.notifications.items;
    ui.set_username(snapshot.account.username.as_str().into());
    ui.set_initial(
        snapshot
            .account
            .username
            .chars()
            .next()
            .unwrap_or('?')
            .to_string()
            .into(),
    );
    ui.set_followers(format!("+{} today", snapshot.today.followers).into());
    ui.set_follower_total(
        snapshot
            .account
            .follower_total
            .map(|n| n.to_string())
            .unwrap_or_default()
            .into(),
    );
    let b = &snapshot.buzz;
    let values = [b.blue, b.yellow, b.green];
    ui.set_balances(
        Rc::new(VecModel::from(
            values.map(|v| feed::compact(v).into()).to_vec(),
        ))
        .into(),
    );
    ui.set_totals(
        Rc::new(VecModel::from(
            values
                .map(|v| {
                    v.map(|n| n.to_string())
                        .unwrap_or_else(|| "—".to_string())
                        .into()
                })
                .to_vec(),
        ))
        .into(),
    );
    let mut exact = String::from("Buzz balances");
    for (name, value) in ["Blue", "Yellow", "Green"].into_iter().zip(values) {
        if let Some(v) = value.filter(|v| *v > 0.) {
            exact.push_str(&format!("\n{name}   {v}"));
        }
    }
    ui.set_exact(exact.into());
    let counts = (0..7)
        .map(|i| {
            let count = if i == 0 {
                snapshot.notifications.unread_count
            } else {
                items
                    .iter()
                    .filter(|n| !n.read && feed::matches(n, i))
                    .count()
            };
            count.min(100) as i32
        })
        .collect::<Vec<_>>();
    ui.set_counts(Rc::new(VecModel::from(counts)).into());
    ui.set_busy_sync(snapshot.sync.updating);
    ui.set_connected(
        snapshot.credential_configured
            && snapshot.sync.error.is_none()
            && snapshot.sync.last_success.is_some(),
    );
    ui.set_status(
        snapshot
            .sync
            .error
            .clone()
            .unwrap_or_else(|| {
                if snapshot.sync.updating {
                    "Syncing…".into()
                } else {
                    format!("{} notifications", items.len())
                }
            })
            .into(),
    );
    ui.set_access(
        Rc::new(VecModel::from(
            snapshot
                .permissions
                .iter()
                .map(|p| PermissionRow {
                    label: p.label.into(),
                    description: p.description.into(),
                    granted: p.granted,
                })
                .collect::<Vec<_>>(),
        ))
        .into(),
    );
    ui.set_can_read(
        snapshot
            .account
            .token_scope
            .is_some_and(|s| s & 4_194_304 != 0),
    );
    ui.set_can_thank(
        snapshot
            .account
            .token_scope
            .is_some_and(|s| s & 524_288 != 0),
    );
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let demo = std::env::args().any(|s| s == "--demo");
    let local = std::env::args().any(|s| s == "--local");
    let online = !demo && !local;
    let engine = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()?;
    let _enter = engine.enter();
    let _lock = if online {
        let path = live::directory()?;
        std::fs::create_dir_all(&path)?;
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.join("preview.lock"))?;
        file.try_lock()?;
        Some(file)
    } else {
        None
    };
    let toast_error = online
        && !std::env::args().any(|arg| arg == "--measure")
        && live::register_toasts().is_err();
    let rt = if online {
        live::load()?
    } else {
        std::sync::Arc::new(storage::AppRuntime::offline())
    };
    let state = if demo {
        model::AppSnapshot::new(&demo::sample(), false)
    } else if local {
        feed::local_snapshot().ok_or(error::AppError::StateRead)?
    } else {
        engine.block_on(sync::snapshot(&rt))?
    };
    slint::BackendSelector::new().select()?;
    let ui = Companion::new()?;
    let size_dir = if online && !std::env::args().any(|arg| arg == "--measure") {
        Some(live::directory()?)
    } else {
        None
    };
    ui.set_zoomed(size_dir.as_deref().is_some_and(live::zoomed));
    if let Some(size) = size_dir.as_deref().and_then(window_size::restore) {
        ui.window().set_size(size);
    }
    let resize_timer = slint::Timer::default();
    let (app, mut events) = tokio::sync::mpsc::unbounded_channel();
    ui.set_online(online);
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    ui.set_local(local);
    let tx = app.clone();
    ui.on_action(move |key, value| {
        let _ = tx.send(live::Event::Action(key.to_string(), value.to_string()));
    });
    let weak = ui.as_weak();
    let modifiers = std::cell::Cell::new(ModifiersState::empty());
    ui.window().on_winit_window_event(move |window, event| {
        let Some(ui) = weak.upgrade() else {
            return EventResult::Propagate;
        };
        if let WindowEvent::Resized(size) = event
            && let Some(dir) = size_dir.as_ref()
            && !window.is_minimized()
            && size.width > 0
            && size.height > 0
        {
            let scale = f64::from(window.scale_factor());
            let (width, height) = (
                (f64::from(size.width) / scale).round(),
                (f64::from(size.height) / scale).round(),
            );
            let path = dir.clone();
            resize_timer.start(
                slint::TimerMode::SingleShot,
                std::time::Duration::from_millis(350),
                move || {
                    if window_size::remember(&path, width, height).is_err() {
                        eprintln!("Could not save window size");
                    }
                },
            );
        }
        if matches!(event, WindowEvent::Focused(true) | WindowEvent::Resized(_)) {
            ui.invoke_action("visible".into(), "".into());
        }
        match event {
            WindowEvent::ModifiersChanged(state) => modifiers.set(state.state()),
            WindowEvent::Focused(false) => modifiers.set(ModifiersState::empty()),
            WindowEvent::KeyboardInput { event, .. }
                if event.state == ElementState::Pressed
                    && modifiers.get() == ModifiersState::CONTROL =>
            {
                let value = match event.physical_key {
                    PhysicalKey::Code(KeyCode::NumpadAdd) => "125",
                    PhysicalKey::Code(KeyCode::NumpadSubtract) => "100",
                    _ => return EventResult::Propagate,
                };
                if !event.repeat {
                    ui.invoke_action("zoom".into(), value.into());
                }
                return EventResult::PreventDefault;
            }
            _ => {}
        }
        let back = match event {
            WindowEvent::KeyboardInput { event, .. } => {
                event.state == ElementState::Pressed
                    && matches!(
                        event.logical_key,
                        Key::Named(NamedKey::Escape | NamedKey::BrowserBack | NamedKey::GoBack)
                    )
            }
            WindowEvent::MouseInput {
                button: MouseButton::Back,
                state: ElementState::Pressed,
                ..
            } => true,
            // winit inverts Windows WM_MOUSEHWHEEL, so a left tilt is positive.
            WindowEvent::MouseWheel {
                delta: MouseScrollDelta::LineDelta(x, y),
                ..
            } => *x > 0. && *y == 0.,
            _ => false,
        };
        if back
            && (ui.get_options()
                || ui.get_color_index() >= 0
                || !ui.get_detail().is_empty()
                || !ui.get_confirm().is_empty())
        {
            ui.invoke_return_to_feed();
            return EventResult::PreventDefault;
        }
        if let WindowEvent::KeyboardInput { event, .. } = event
            && event.state == ElementState::Pressed
            && !ui.get_options()
            && ui.get_detail().is_empty()
            && ui.get_confirm().is_empty()
            && let Key::Named(key) = &event.logical_key
        {
            let row_height = ui.get_row_height();
            let height =
                (window.size().height as f32 / window.scale_factor() - 187.).max(row_height);
            let end = (height - ui.get_entries().row_count() as f32 * row_height).min(0.);
            let y = match key {
                NamedKey::PageDown => ui.get_offset() - height,
                NamedKey::PageUp => ui.get_offset() + height,
                NamedKey::Home => 0.,
                NamedKey::End => end,
                NamedKey::F5 => {
                    ui.invoke_action("sync".into(), "".into());
                    return EventResult::PreventDefault;
                }
                _ => return EventResult::Propagate,
            };
            ui.set_offset(y.clamp(end, 0.));
            return EventResult::PreventDefault;
        }
        EventResult::Propagate
    });
    let weak = ui.as_weak();
    ui.on_reload(move |_| {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_action("sync".into(), "".into());
        }
    });
    let weak = ui.as_weak();
    ui.on_choose(move |i| {
        if let Some(ui) = weak.upgrade() {
            ui.invoke_action("filter".into(), i.to_string().into());
        }
    });
    let weak = ui.as_weak();
    ui.on_drag(move |resize| {
        if let Some(ui) = weak.upgrade() {
            ui.window().with_winit_window(|w| {
                let _ = if resize {
                    w.drag_resize_window(ResizeDirection::SouthEast)
                } else {
                    w.drag_window()
                };
            });
        }
    });
    let weak = ui.as_weak();
    ui.on_minimize(move || {
        if let Some(ui) = weak.upgrade() {
            ui.window().set_minimized(true)
        }
    });
    let weak = ui.as_weak();
    ui.on_close_window(move || {
        if let Some(ui) = weak.upgrade() {
            if ui.get_to_tray() {
                if ui.hide().is_ok() {
                    ui.invoke_action("hidden".into(), "".into());
                }
            } else {
                let _ = slint::quit_event_loop();
            }
        }
    });
    let weak = ui.as_weak();
    ui.window().on_close_requested(move || {
        if let Some(ui) = weak.upgrade() {
            if ui.get_to_tray() {
                ui.invoke_action("hidden".into(), "".into());
            } else {
                let _ = slint::quit_event_loop();
            }
        }
        slint::CloseRequestResponse::HideWindow
    });
    let menu = Menu::new();
    let open = MenuItem::with_id("show", "Show", true, None);
    let quit = MenuItem::with_id("quit", "Quit", true, None);
    let refresh = MenuItem::with_id("sync", "Sync now", online, None);
    menu.append_items(&[&open, &refresh, &quit])?;
    let tray = TrayIconBuilder::new()
        .with_tooltip("Civitai Companion 2")
        .with_icon(tray_icon::Icon::from_resource(32512, Some((32, 32)))?)
        .with_menu(Box::new(menu))
        .with_menu_on_left_click(false)
        .build()?;
    let weak = ui.as_weak();
    MenuEvent::set_event_handler(Some(move |event: MenuEvent| match event.id.as_ref() {
        "show" => {
            let _ = weak.upgrade_in_event_loop(|ui| show(&ui));
        }
        "sync" => {
            let _ = weak.upgrade_in_event_loop(|ui| ui.invoke_action("sync".into(), "".into()));
        }
        "quit" => {
            let _ = slint::quit_event_loop();
        }
        _ => {}
    }));
    TRAY_UI.with(|target| {
        let _ = target.set(ui.as_weak());
    });
    // The tray HWND belongs to this UI thread. No Rust pointers are passed to Windows.
    if !unsafe { SetWindowSubclass(HWND(tray.window_handle()), Some(tray_click), 1, 0) }.as_bool() {
        let _ = app.send(live::Event::Notice(
            "Use the tray menu to reopen the window".into(),
        ));
    }
    if !std::env::args().any(|s| s == "--minimized") {
        show(&ui);
    }
    let mut view = view::View::new(rt.clone(), app.clone(), tray, state);
    view.init(&ui);
    if toast_error {
        let _ = app.send(live::Event::Notice(
            "Windows notification registration failed".into(),
        ));
    }
    let weak = ui.as_weak();
    slint::spawn_local(async move {
        while let Some(event) = events.recv().await {
            let Some(ui) = weak.upgrade() else { break };
            view.event(&ui, event);
        }
    })?;
    if online {
        live::start(app, rt);
    }
    slint::run_event_loop_until_quit()?;
    Ok(())
}
