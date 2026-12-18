//! Remembers the window size between launches (size only; the minimum stays enforced by the window config).
use std::{fs, path::PathBuf};

use serde::{Deserialize, Serialize};
#[cfg(not(native_ui))]
use tauri::{AppHandle, Manager, Window};

const FILE_NAME: &str = "window-size.json";
const MIN: (f64, f64) = (430.0, 540.0);
const MAX: (f64, f64) = (4000.0, 3000.0);

#[derive(Serialize, Deserialize)]
struct Size {
    width: f64,
    height: f64,
}

#[cfg(not(native_ui))]
fn path(app: &AppHandle) -> Option<PathBuf> {
    app.path()
        .app_local_data_dir()
        .ok()
        .map(|dir| dir.join(FILE_NAME))
}

/// Saved logical size, clamped to the allowed range; `None` when missing or unreadable.
#[cfg(not(native_ui))]
pub fn load(app: &AppHandle) -> Option<(f64, f64)> {
    read_size(path(app)?)
}

fn read_size(path: PathBuf) -> Option<(f64, f64)> {
    if fs::metadata(&path).ok()?.len() > 1024 {
        return None;
    }
    let size: Size = serde_json::from_slice(&fs::read(path).ok()?).ok()?;
    clamp(size.width, size.height)
}

fn clamp(width: f64, height: f64) -> Option<(f64, f64)> {
    (width.is_finite() && height.is_finite())
        .then(|| (width.clamp(MIN.0, MAX.0), height.clamp(MIN.1, MAX.1)))
}

#[cfg(not(native_ui))]
pub fn schedule_save(window: &Window) {
    use std::sync::atomic::{AtomicU64, Ordering};
    static RESIZE: AtomicU64 = AtomicU64::new(0);
    let ticket = RESIZE.fetch_add(1, Ordering::Relaxed) + 1;
    let window = window.clone();
    tauri::async_runtime::spawn(async move {
        tokio::time::sleep(std::time::Duration::from_millis(350)).await;
        if RESIZE.load(Ordering::Relaxed) == ticket {
            save(&window);
        }
    });
}

#[cfg(not(native_ui))]
pub fn save(window: &Window) {
    if window.is_minimized().unwrap_or(true) || window.is_maximized().unwrap_or(false) {
        return;
    }
    let (Ok(size), Ok(scale), Some(path)) = (
        window.inner_size(),
        window.scale_factor(),
        path(window.app_handle()),
    ) else {
        return;
    };
    if let Some((width, height)) = clamp(
        f64::from(size.width) / scale,
        f64::from(size.height) / scale,
    ) && let Ok(json) = serde_json::to_vec(&Size { width, height })
    {
        let _ = fs::write(path, json);
    }
}

#[cfg(native_ui)]
pub fn restore(dir: &std::path::Path) -> Option<slint::LogicalSize> {
    let (width, height) = read_size(dir.join(FILE_NAME))?;
    Some(slint::LogicalSize::new(width as f32, height as f32))
}

#[cfg(native_ui)]
pub fn remember(dir: &std::path::Path, width: f64, height: f64) -> std::io::Result<()> {
    use std::io::Write;
    if width < MIN.0 || height < MIN.1 {
        return Ok(());
    }
    if let Some((width, height)) = clamp(width, height) {
        let path = dir.join(FILE_NAME);
        if read_size(path.clone()) == Some((width, height)) {
            return Ok(());
        }
        let mut file = atomic_write_file::AtomicWriteFile::open(path)?;
        file.write_all(&serde_json::to_vec(&Size { width, height })?)?;
        file.commit()?;
    }
    Ok(())
}
