use crate::{Companion, badge_icon};
use slint::{
    ComponentHandle,
    winit_030::{
        WinitWindowAccessor,
        winit::raw_window_handle::{HasWindowHandle, RawWindowHandle},
    },
};
use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::*,
        UI::{
            Shell::{ITaskbarList3, TaskbarList},
            WindowsAndMessaging::{CreateIcon, DestroyIcon, HICON},
        },
    },
    core::PCWSTR,
};

pub fn update(ui: &Companion, tray: &tray_icon::TrayIcon, count: usize) {
    if let Ok(img) = image::load_from_memory(include_bytes!("../../../src-tauri/icons/32x32.png")) {
        let raw = img.into_rgba8().into_raw();
        let rgba = if count == 0 {
            raw
        } else {
            badge_icon::badged_pixels(&raw, 32, 32, count)
        };
        if let Ok(icon) = tray_icon::Icon::from_rgba(rgba, 32, 32) {
            let _ = tray.set_icon(Some(icon));
        }
    }
    let _ = tray.set_tooltip(Some(format!("Civitai Companion Native · {count} unread")));
    ui.window().with_winit_window(|w| {
        let Ok(handle) = w.window_handle() else {
            return;
        };
        let RawWindowHandle::Win32(win) = handle.as_raw() else {
            return;
        };
        // The handle stays borrowed on the UI thread. Windows copies the icon on SetOverlayIcon.
        unsafe {
            let init = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            if let Ok(taskbar) =
                CoCreateInstance::<_, ITaskbarList3>(&TaskbarList, None, CLSCTX_INPROC_SERVER)
            {
                let _ = taskbar.HrInit();
                let icon = if count > 0 {
                    let mut bgra = badge_icon::overlay_pixels(count);
                    for px in bgra.as_chunks_mut::<4>().0 {
                        px.swap(0, 2);
                    }
                    CreateIcon(None, 32, 32, 1, 32, [0u8; 128].as_ptr(), bgra.as_ptr())
                        .unwrap_or_default()
                } else {
                    HICON::default()
                };
                let _ =
                    taskbar.SetOverlayIcon(HWND(win.hwnd.get() as *mut _), icon, PCWSTR::null());
                if !icon.is_invalid() {
                    let _ = DestroyIcon(icon);
                }
            }
            if init.is_ok() {
                CoUninitialize();
            }
        }
    });
}
