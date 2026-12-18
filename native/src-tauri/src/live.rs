use crate::{
    audio,
    civitai::CivitaiClient,
    commands,
    error::{AppError, AppResult},
    model::*,
    storage::AppRuntime,
    sync,
};
use std::{path::PathBuf, sync::Arc};
use tokio::sync::mpsc::UnboundedSender;

pub const ID: &str = "com.civitaicompanion.nativepreview";
pub type AppHandle = UnboundedSender<Event>;

pub enum Event {
    Action(String, String),
    State(Box<AppSnapshot>),
    Notice(String),
    Done(AppResult<String>),
    Ledger(u64, bool, AppResult<Option<crate::view::LedgerPage>>),
    Photo(String, Option<image::RgbaImage>),
    Trim,
    Show,
}

pub async fn emit_state(
    app: &AppHandle,
    runtime: &AppRuntime,
    failed_sound: Option<String>,
) -> AppResult<AppSnapshot> {
    let snap = sync::snapshot(runtime).await?;
    let _ = app.send(Event::State(Box::new(snap.clone())));
    if failed_sound.is_some() {
        let _ = app.send(Event::Notice("Audio playback failed".into()));
    }
    Ok(snap)
}

pub async fn verify_identity(runtime: &AppRuntime, client: &CivitaiClient) -> AppResult<()> {
    let id = client.get_identity().await?.user_id;
    if id.is_none() || id != runtime.data.read().await.account.user_id {
        return Err(AppError::Unauthorized);
    }
    Ok(())
}

fn launcher() -> AppResult<auto_launch::AutoLaunch> {
    let path = std::env::current_exe().map_err(|_| AppError::Operation)?;
    auto_launch::AutoLaunchBuilder::new()
        // Reuse the original startup entry so upgrades can disable it.
        .set_app_name("Civitai Companion Native Preview")
        .set_app_path(path.to_str().ok_or(AppError::Operation)?)
        .set_args(&["--minimized"])
        .build()
        .map_err(|_| AppError::Operation)
}

pub fn set_autostart(on: bool) -> AppResult<()> {
    let launch = launcher()?;
    if on {
        launch.enable()
    } else {
        launch.disable()
    }
    .map_err(|_| AppError::Operation)
}

pub fn directory() -> AppResult<PathBuf> {
    Ok(dirs::data_local_dir().ok_or(AppError::StateRead)?.join(ID))
}

// Keep this device-specific preference separate from the shared 1.x backup schema.
const ZOOM_FILE: &str = "list-zoom.json";

pub fn zoomed(dir: &std::path::Path) -> bool {
    let path = dir.join(ZOOM_FILE);
    std::fs::metadata(&path).is_ok_and(|m| m.len() == 3)
        && std::fs::read(path).is_ok_and(|v| v == b"125")
}

pub fn save_zoom(dir: &std::path::Path, zoomed: bool) -> std::io::Result<()> {
    use std::io::Write;
    let mut file = atomic_write_file::AtomicWriteFile::open(dir.join(ZOOM_FILE))?;
    file.write_all(if zoomed { b"125" } else { b"100" })?;
    file.commit()
}

pub fn load() -> AppResult<Arc<AppRuntime>> {
    let app = AppRuntime::load_from(directory()?)?;
    let mut data = app.data.blocking_write();
    data.settings.start_with_windows = launcher()?.is_enabled().unwrap_or(false);
    if !app.credential_configured() {
        sync::reset_account_state(&mut data);
    }
    drop(data);
    Ok(Arc::new(app))
}

// Unpackaged portable builds have no installer to register their toast identity.
pub fn register_toasts() -> windows::core::Result<()> {
    use windows::{
        Win32::{System::Registry::*, UI::Shell::SetCurrentProcessExplicitAppUserModelID},
        core::{HSTRING, PCWSTR, w},
    };
    let path = HSTRING::from(format!(r"Software\Classes\AppUserModelId\{ID}"));
    let name = w!("Civitai Companion 2");
    let mut key = HKEY::default();
    // Windows copies these UTF-16 strings. The volatile user key expires at logoff.
    unsafe {
        SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(ID))?;
        RegCreateKeyExW(
            HKEY_CURRENT_USER,
            &path,
            None,
            PCWSTR::null(),
            REG_OPTION_VOLATILE,
            KEY_SET_VALUE,
            None,
            &mut key,
            None,
        )
        .ok()?;
        let bytes = std::slice::from_raw_parts(name.as_ptr().cast::<u8>(), (name.len() + 1) * 2);
        let result = RegSetValueExW(key, w!("DisplayName"), None, REG_SZ, Some(bytes));
        let _ = RegCloseKey(key);
        result.ok()
    }
}

pub fn start(app: AppHandle, rt: Arc<AppRuntime>) {
    let notify = app.clone();
    let state = rt.clone();
    tokio::spawn(async move {
        if !std::env::args().any(|s| s == "--measure")
            && state.data.read().await.settings.check_updates
        {
            let current = env!("CARGO_PKG_VERSION")
                .split('-')
                .next()
                .unwrap_or_default();
            if let Ok(Some(v)) = crate::update::newer_release(current).await {
                let _ = notify.send(Event::Notice(format!("Version {v} available on GitHub")));
            }
        }
    });
    tokio::spawn(async move {
        audio::warm_up_notification_audio().await;
        if let Err(e) = sync::synchronize(&app, &rt, "startup").await {
            let _ = app.send(Event::Notice(e.public_message()));
        }
        sync::start_scheduler(app, rt);
    });
}

pub fn open_link(value: &str) -> AppResult<()> {
    let url = crate::security::canonical_external_url(value)?;
    open::that_detached(url.as_str()).map_err(|_| AppError::Operation)
}

pub fn import_path() -> AppResult<PathBuf> {
    Ok(dirs::download_dir()
        .ok_or(AppError::Operation)?
        .join("civitai-companion-preferences.json"))
}

pub async fn action(
    app: &AppHandle,
    rt: &AppRuntime,
    what: &str,
    value: String,
) -> AppResult<String> {
    let result = match what {
        "sync" => {
            sync::synchronize(app, rt, "manual").await?;
            ""
        }
        "read-all" => {
            commands::mark_all_notifications_read_inner(app, rt).await?;
            "All marked as read"
        }
        "thanks" => {
            commands::send_thanks_inner(app, rt, value).await?;
            "Thanks sent"
        }
        "thanked" => {
            commands::mark_all_tips_thanked_inner(app, rt).await?;
            "Tips marked locally"
        }
        "test" => {
            let _guard = rt.account_guard.read().await;
            commands::test_connection_inner().await?;
            "Connection successful"
        }
        "save-key" => {
            commands::configure_api_key_inner(app, rt, value).await?;
            "API key saved"
        }
        "remove-key" => {
            if !crate::credentials::has_override()? {
                return Ok("No 2.0 key to remove".into());
            }
            commands::remove_api_key_inner(app, rt).await?;
            sync::synchronize(app, rt, "startup").await?;
            "2.0 key removed"
        }
        "reset" => {
            commands::reset_cached_data_inner(app, rt).await?;
            "Cache reset"
        }
        "play" => {
            if !audio::play_notification_sound_async(value).await {
                return Err(AppError::Operation);
            }
            "Sound played"
        }
        "export" => {
            let settings = rt.data.read().await.settings.clone();
            let json = serde_json::to_string_pretty(&PreferencesBackup::new(&settings))
                .map_err(|_| AppError::Operation)?;
            commands::write_preferences_backup(&import_path()?, &json)?;
            "Saved in Downloads"
        }
        "import" => {
            use std::io::Read;
            let mut json = String::new();
            std::fs::File::open(import_path()?)
                .map_err(|_| AppError::StateRead)?
                .take(MAX_BACKUP_BYTES as u64 + 1)
                .read_to_string(&mut json)
                .map_err(|_| AppError::InvalidBackup)?;
            commands::import_preferences_inner(app, rt, json).await?;
            "Preferences imported"
        }
        "github" | "repo" => {
            let url = if what == "repo" {
                crate::update::REPO_URL
            } else {
                crate::update::RELEASES_URL
            };
            open::that_detached(url).map_err(|_| AppError::Operation)?;
            ""
        }
        "settings" => {
            let current = rt.data.read().await.settings.clone();
            let patch = patch(&current, &value)?;
            commands::update_settings_inner(app, rt, patch).await?;
            "Settings saved"
        }
        _ => return Err(AppError::InvalidInput),
    };
    Ok(result.into())
}

fn patch(current: &Settings, value: &str) -> AppResult<SettingsPatch> {
    let mut p = SettingsPatch::default();
    match value {
        "tray" => p.close_to_tray = Some(!current.close_to_tray),
        "toast" => p.windows_notifications_enabled = Some(!current.windows_notifications_enabled),
        "start" => p.start_with_windows = Some(!current.start_with_windows),
        "updates" => p.check_updates = Some(!current.check_updates),
        "thanks" => p.thanks_enabled = Some(!current.thanks_enabled),
        "threads" => p.thread_responses_enabled = Some(!current.thread_responses_enabled),
        "comments" | "followers" | "milestones" | "models" | "collections" | "articles" => {
            let mut groups = current.notification_types.clone();
            let flag = match value {
                "comments" => &mut groups.comments,
                "followers" => &mut groups.followers,
                "milestones" => &mut groups.milestones,
                "models" => &mut groups.models,
                "collections" => &mut groups.collections,
                _ => &mut groups.articles,
            };
            *flag = !*flag;
            p.notification_types = Some(groups);
        }
        _ if value
            .split_once(':')
            .is_some_and(|(key, _)| key.ends_with("-sound")) =>
        {
            let (key, id) = value.split_once(':').ok_or(AppError::InvalidInput)?;
            let mut sounds = current.notification_sounds.clone();
            let slot = match key {
                "activity-sound" => &mut sounds.site_activity,
                "tip-sound" => &mut sounds.tips,
                "follow-sound" => &mut sounds.followers,
                _ => return Err(AppError::InvalidInput),
            };
            *slot = match id {
                "0" => None,
                "1" | "2" | "3" | "4" => Some(id.to_owned()),
                _ => return Err(AppError::InvalidInput),
            };
            p.notification_sounds = Some(sounds);
        }
        _ if value.starts_with("minutes:") => {
            p.polling_minutes = Some(
                value[8..]
                    .trim()
                    .parse()
                    .map_err(|_| AppError::InvalidInput)?,
            )
        }
        _ if value.starts_with("message:") => p.thanks_message = Some(value[8..].into()),
        _ => return Err(AppError::InvalidInput),
    }
    Ok(p)
}
