#[cfg(not(native_ui))]
use crate::{audio, media, security::canonical_external_url};
#[cfg(not(native_ui))]
use std::sync::{Arc, atomic::Ordering};
use std::{io::Write, path::Path};

#[cfg(native_ui)]
use crate::live::AppHandle;
use atomic_write_file::AtomicWriteFile;
#[cfg(not(native_ui))]
use tauri::{AppHandle, Manager, State};
#[cfg(not(native_ui))]
use tauri_plugin_autostart::ManagerExt;
#[cfg(not(native_ui))]
use tauri_plugin_opener::OpenerExt;
use zeroize::Zeroizing;

use crate::{
    civitai::{CivitaiClient, thanks_comment_html},
    credentials,
    error::{AppError, AppResult},
    model::{
        AppSnapshot, BuzzAccountType, BuzzTransactionPage, ConnectionResult, MAX_BACKUP_BYTES,
        MAX_THANKS_LEDGER, PreferencesBackup, Settings, SettingsPatch, now_iso,
        permission_statuses, thanks_key,
    },
    storage::AppRuntime,
    sync,
};

#[cfg(not(native_ui))]
type CommandResult<T> = Result<T, String>;

#[cfg(not(native_ui))]
fn public<T>(result: AppResult<T>) -> CommandResult<T> {
    result.map_err(|error| error.public_message())
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn get_snapshot(runtime: State<'_, Arc<AppRuntime>>) -> CommandResult<AppSnapshot> {
    let mut snapshot = public(sync::snapshot(&runtime).await)?;
    snapshot.startup_sound = runtime.pending_sound.lock().await.take();
    if let Some((generation, view)) = runtime.resume_view.lock().await.take()
        && generation == snapshot.account_generation
    {
        snapshot.resume_view = Some(view);
    }
    Ok(snapshot)
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn release_tray_window(
    window: tauri::WebviewWindow,
    runtime: State<'_, Arc<AppRuntime>>,
    epoch: u64,
    generation: u64,
    view: crate::model::NotificationView,
) -> CommandResult<()> {
    let _guard = runtime.window_guard.lock().await;
    if window.label() != "main" || !view.valid() {
        return Err(AppError::InvalidInput.public_message());
    }
    if runtime.tray_epoch.load(Ordering::SeqCst) != epoch
        || generation != runtime.account_generation()
        || !runtime.close_to_tray()
        || window.is_visible().unwrap_or(true)
    {
        return Ok(());
    }
    let mut saved = runtime.resume_view.lock().await;
    *saved = Some((generation, view));
    if window.destroy().is_err() {
        *saved = None;
        return Err(AppError::Operation.public_message());
    }
    runtime.low_memory.store(false, Ordering::Relaxed);
    Ok(())
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn configure_api_key(
    app: AppHandle,
    runtime: State<'_, Arc<AppRuntime>>,
    api_key: String,
) -> CommandResult<AppSnapshot> {
    public(configure_api_key_inner(&app, &runtime, api_key).await)
}

pub(crate) async fn configure_api_key_inner(
    app: &AppHandle,
    runtime: &AppRuntime,
    api_key: String,
) -> AppResult<AppSnapshot> {
    let account_guard = runtime.account_guard.write().await;
    let api_key = Zeroizing::new(api_key);
    credentials::validate(&api_key)?;
    let client = CivitaiClient::new(Zeroizing::new(api_key.trim().to_owned()))?;
    let identity = client.get_identity().await?;
    if !identity.user_id.is_some_and(|id| id > 0) {
        return Err(AppError::InvalidResponse);
    }
    credentials::store(client.credential())?;
    runtime.set_credential_configured(true);
    {
        let mut data = runtime.data.write().await;
        reset_for_identity(&mut data, identity.user_id);
        data.account.user_id = identity.user_id;
        data.account.username = identity.username;
        data.account.token_scope = identity.token_scope;
        data.account.profile_image_url = identity.profile_image_url;
        runtime.advance_account_generation();
        runtime.persist(&data)?;
    }
    // Publish the transition before fetching new data, including when sync fails.
    sync::emit_state(app, runtime, None).await?;
    drop(account_guard);
    sync::synchronize(app, runtime, "credential-updated").await
}

fn reset_for_identity(data: &mut crate::model::PersistedData, user_id: Option<i64>) {
    let ledger = (user_id.is_some() && data.account.user_id == user_id)
        .then(|| std::mem::take(&mut data.thanks_ledger));
    sync::reset_account_state(data);
    if let Some(ledger) = ledger {
        data.thanks_ledger = ledger;
    }
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn remove_api_key(
    app: AppHandle,
    runtime: State<'_, Arc<AppRuntime>>,
) -> CommandResult<AppSnapshot> {
    public(remove_api_key_inner(&app, &runtime).await)
}

pub(crate) async fn remove_api_key_inner(
    app: &AppHandle,
    runtime: &AppRuntime,
) -> AppResult<AppSnapshot> {
    let _account_guard = runtime.account_guard.write().await;
    credentials::remove()?;
    runtime.set_credential_configured(false);
    {
        let mut data = runtime.data.write().await;
        sync::reset_account_state(&mut data);
        runtime.advance_account_generation();
        runtime.persist(&data)?;
    }
    sync::emit_state(app, runtime, None).await
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn test_connection(
    runtime: State<'_, Arc<AppRuntime>>,
) -> CommandResult<ConnectionResult> {
    let _account_guard = runtime.account_guard.read().await;
    public(test_connection_inner().await)
}

pub(crate) async fn test_connection_inner() -> AppResult<ConnectionResult> {
    let (username, token_scope) = sync::test_connection().await?;
    Ok(ConnectionResult {
        username,
        token_scope,
        permissions: permission_statuses(token_scope),
    })
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn sync_now(
    app: AppHandle,
    runtime: State<'_, Arc<AppRuntime>>,
) -> CommandResult<AppSnapshot> {
    public(sync::synchronize(&app, &runtime, "manual").await)
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn update_settings(
    app: AppHandle,
    runtime: State<'_, Arc<AppRuntime>>,
    patch: SettingsPatch,
) -> CommandResult<AppSnapshot> {
    public(update_settings_inner(&app, &runtime, patch).await)
}

pub(crate) async fn update_settings_inner(
    app: &AppHandle,
    runtime: &AppRuntime,
    patch: SettingsPatch,
) -> AppResult<AppSnapshot> {
    let _account_guard = runtime.account_guard.write().await;
    let current = runtime.data.read().await.settings.clone();
    let settings = patch.apply(&current).ok_or(AppError::InvalidInput)?;
    let close_to_tray = settings.close_to_tray;
    if settings.start_with_windows != current.start_with_windows {
        #[cfg(native_ui)]
        crate::live::set_autostart(settings.start_with_windows)?;
        #[cfg(not(native_ui))]
        if settings.start_with_windows {
            app.autolaunch().enable().map_err(|_| AppError::Operation)?;
        } else {
            app.autolaunch()
                .disable()
                .map_err(|_| AppError::Operation)?;
        }
    }
    {
        let mut data = runtime.data.write().await;
        data.settings = settings;
        runtime.persist(&data)?;
    }
    runtime.set_close_to_tray(close_to_tray);
    runtime.scheduler_wakeup.notify_one();
    sync::emit_state(app, runtime, None).await
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn mark_notification_read(
    app: AppHandle,
    runtime: State<'_, Arc<AppRuntime>>,
    notification_id: String,
) -> CommandResult<AppSnapshot> {
    public(mark_notification_read_inner(&app, &runtime, notification_id).await)
}

pub(crate) async fn mark_notification_read_inner(
    app: &AppHandle,
    runtime: &AppRuntime,
    notification_id: String,
    #[cfg(native_ui)] generation: u64,
) -> AppResult<AppSnapshot> {
    let _account_guard = runtime.account_guard.write().await;
    #[cfg(native_ui)]
    {
        // A queued click can arrive after a sync, another click, or a key change.
        if generation != runtime.account_generation()
            || !crate::feed::can_mark(&*runtime.data.read().await, &notification_id)
        {
            return sync::snapshot(runtime).await;
        }
    }
    let client = CivitaiClient::new(credentials::read()?)?;
    #[cfg(native_ui)]
    crate::live::verify_identity(runtime, &client).await?;
    client.mark_notification_read(&notification_id).await?;
    {
        let mut data = runtime.data.write().await;
        let changed = data
            .notifications
            .items
            .iter_mut()
            .find(|item| item.id == notification_id)
            .is_some_and(|item| {
                if item.read {
                    return false;
                }
                item.read = true;
                true
            });
        if changed {
            data.notifications.unread_count = data.notifications.unread_count.saturating_sub(1);
        }
        runtime.persist(&data)?;
    }
    sync::emit_state(app, runtime, None).await
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn send_thanks(
    app: AppHandle,
    runtime: State<'_, Arc<AppRuntime>>,
    notification_id: String,
) -> CommandResult<AppSnapshot> {
    public(send_thanks_inner(&app, &runtime, notification_id).await)
}

/// Posts "@donor <custom message>" once per donor and image. Only the notification id comes from the UI.
pub(crate) async fn send_thanks_inner(
    app: &AppHandle,
    runtime: &AppRuntime,
    notification_id: String,
) -> AppResult<AppSnapshot> {
    let _account_guard = runtime.account_guard.write().await;
    let _guard = runtime.thanks_guard.lock().await;
    let (image_id, user_id, username, message, key, already_thanked) = {
        let data = runtime.data.read().await;
        if !data.settings.thanks_enabled {
            return Err(AppError::InvalidInput);
        }
        let item = data
            .notifications
            .items
            .iter()
            .find(|item| item.id == notification_id)
            .ok_or(AppError::InvalidInput)?;
        let (image_id, user_id) = item
            .tip_image_id
            .zip(item.tip_user_id)
            .ok_or(AppError::InvalidInput)?;
        let key = thanks_key(image_id, user_id);
        let already_thanked = data.thanks_ledger.contains_key(&key);
        (
            image_id,
            user_id,
            item.username.clone().ok_or(AppError::InvalidInput)?,
            data.settings.thanks_message.clone(),
            key,
            already_thanked,
        )
    };
    if already_thanked {
        return sync::emit_state(app, runtime, None).await;
    }
    let content =
        thanks_comment_html(user_id, &username, &message).ok_or(AppError::InvalidInput)?;
    let client = CivitaiClient::new(credentials::read()?)?;
    #[cfg(native_ui)]
    crate::live::verify_identity(runtime, &client).await?;
    client.post_image_comment(image_id, &content).await?;
    {
        let mut data = runtime.data.write().await;
        data.thanks_ledger.insert(key, now_iso());
        trim_thanks_ledger(&mut data);
        runtime.persist(&data)?;
    }
    sync::emit_state(app, runtime, None).await
}

fn trim_thanks_ledger(data: &mut crate::model::PersistedData) {
    while data.thanks_ledger.len() > MAX_THANKS_LEDGER {
        let Some(oldest) = data
            .thanks_ledger
            .iter()
            .min_by(|a, b| a.1.cmp(b.1))
            .map(|(key, _)| key.clone())
        else {
            break;
        };
        data.thanks_ledger.remove(&oldest);
    }
}

/// Records every tip on an image in the list as already thanked (for thanks sent by hand on the site).
#[cfg(not(native_ui))]
#[tauri::command]
pub async fn mark_all_tips_thanked(
    app: AppHandle,
    runtime: State<'_, Arc<AppRuntime>>,
) -> CommandResult<AppSnapshot> {
    public(mark_all_tips_thanked_inner(&app, &runtime).await)
}

pub(crate) async fn mark_all_tips_thanked_inner(
    app: &AppHandle,
    runtime: &AppRuntime,
) -> AppResult<AppSnapshot> {
    let _account_guard = runtime.account_guard.write().await;
    let _guard = runtime.thanks_guard.lock().await;
    {
        let mut data = runtime.data.write().await;
        let now = now_iso();
        let keys = data
            .notifications
            .items
            .iter()
            .filter_map(|item| item.tip_image_id.zip(item.tip_user_id))
            .map(|(image, user)| thanks_key(image, user))
            .collect::<Vec<_>>();
        for key in keys {
            data.thanks_ledger.entry(key).or_insert_with(|| now.clone());
        }
        trim_thanks_ledger(&mut data);
        runtime.persist(&data)?;
    }
    sync::emit_state(app, runtime, None).await
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn mark_all_notifications_read(
    app: AppHandle,
    runtime: State<'_, Arc<AppRuntime>>,
) -> CommandResult<AppSnapshot> {
    public(mark_all_notifications_read_inner(&app, &runtime).await)
}

pub(crate) async fn mark_all_notifications_read_inner(
    app: &AppHandle,
    runtime: &AppRuntime,
) -> AppResult<AppSnapshot> {
    let _account_guard = runtime.account_guard.write().await;
    let client = CivitaiClient::new(credentials::read()?)?;
    #[cfg(native_ui)]
    crate::live::verify_identity(runtime, &client).await?;
    client.mark_all_notifications_read().await?;
    {
        let mut data = runtime.data.write().await;
        for item in &mut data.notifications.items {
            item.read = true;
        }
        data.notifications.unread_count = 0;
        runtime.persist(&data)?;
    }
    sync::emit_state(app, runtime, None).await
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn get_buzz_transactions(
    runtime: State<'_, Arc<AppRuntime>>,
    account_type: BuzzAccountType,
    cursor: Option<String>,
) -> CommandResult<BuzzTransactionPage> {
    public(get_buzz_transactions_inner(&runtime, account_type, cursor).await)
}

pub(crate) async fn get_buzz_transactions_inner(
    runtime: &AppRuntime,
    account_type: BuzzAccountType,
    cursor: Option<String>,
) -> AppResult<BuzzTransactionPage> {
    let _account_guard = runtime.account_guard.read().await;
    let generation = runtime.account_generation();
    let user_id = runtime.data.read().await.account.user_id;
    let client = CivitaiClient::new(credentials::read()?)?;
    #[cfg(native_ui)]
    crate::live::verify_identity(runtime, &client).await?;
    let page = client
        .get_buzz_transaction_page(account_type, cursor.as_deref(), user_id)
        .await?;
    if runtime.account_generation() != generation {
        return Err(AppError::Operation);
    }
    Ok(page)
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn preview_sound(sound_id: String) -> CommandResult<Option<String>> {
    if !matches!(sound_id.as_str(), "1" | "2" | "3" | "4") {
        return Err(AppError::InvalidInput.public_message());
    }
    let fallback = sound_id.clone();
    Ok((!audio::play_notification_sound_async(sound_id).await).then_some(fallback))
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn fetch_civitai_image(
    runtime: State<'_, Arc<AppRuntime>>,
    url: String,
) -> CommandResult<tauri::ipc::Response> {
    let _permit = runtime
        .image_fetch_guard
        .acquire()
        .await
        .map_err(|_| AppError::Operation.public_message())?;
    public(media::fetch(&url).await.map(tauri::ipc::Response::new))
}

/// Version of a newer GitHub release, or `None` when up to date, disabled or offline.
#[cfg(not(native_ui))]
#[tauri::command]
pub async fn check_for_update(
    runtime: State<'_, Arc<AppRuntime>>,
) -> CommandResult<Option<String>> {
    if runtime.update_checked.swap(true, Ordering::Relaxed)
        || !runtime.data.read().await.settings.check_updates
    {
        return Ok(None);
    }
    Ok(crate::update::newer_release(env!("CARGO_PKG_VERSION"))
        .await
        .ok()
        .flatten())
}

/// Opens one of two fixed project pages; the frontend never supplies an address.
#[cfg(not(native_ui))]
#[tauri::command]
pub fn open_github_page(app: AppHandle, target: String) -> CommandResult<()> {
    let url = match target.as_str() {
        "repo" => crate::update::REPO_URL,
        "release" => crate::update::RELEASES_URL,
        _ => return public(Err(AppError::InvalidInput)),
    };
    public(
        app.opener()
            .open_url(url, None::<&str>)
            .map_err(|_| AppError::Operation),
    )
}

#[cfg(not(native_ui))]
#[tauri::command]
pub fn open_civitai_url(app: AppHandle, url: String) -> CommandResult<()> {
    public(open_civitai_url_inner(&app, &url))
}

#[cfg(not(native_ui))]
fn open_civitai_url_inner(app: &AppHandle, value: &str) -> AppResult<()> {
    let url = canonical_external_url(value)?;
    app.opener()
        .open_url(url.as_str(), None::<&str>)
        .map_err(|_| AppError::Operation)
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn export_preferences(
    app: AppHandle,
    runtime: State<'_, Arc<AppRuntime>>,
) -> CommandResult<String> {
    let settings = runtime.data.read().await.settings.clone();
    let result = (|| {
        let json = serde_json::to_string_pretty(&PreferencesBackup::new(&settings))
            .map_err(|_| AppError::Operation)?;
        let directory = app.path().download_dir().map_err(|_| AppError::Operation)?;
        std::fs::create_dir_all(&directory).map_err(|_| AppError::Operation)?;
        let path = directory.join("civitai-companion-preferences.json");
        write_preferences_backup(&path, &json)?;
        Ok(path.to_string_lossy().into_owned())
    })();
    public(result)
}

pub(crate) fn write_preferences_backup(path: &Path, json: &str) -> AppResult<()> {
    let mut file = AtomicWriteFile::open(path).map_err(|_| AppError::Operation)?;
    file.write_all(json.as_bytes())
        .map_err(|_| AppError::Operation)?;
    file.commit().map_err(|_| AppError::Operation)
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn import_preferences(
    app: AppHandle,
    runtime: State<'_, Arc<AppRuntime>>,
    json: String,
) -> CommandResult<AppSnapshot> {
    public(import_preferences_inner(&app, &runtime, json).await)
}

pub(crate) async fn import_preferences_inner(
    app: &AppHandle,
    runtime: &AppRuntime,
    json: String,
) -> AppResult<AppSnapshot> {
    let _account_guard = runtime.account_guard.write().await;
    let settings = validate_backup_json(&json)?;
    let current_autostart = runtime.data.read().await.settings.start_with_windows;
    let settings = preserve_local_autostart(settings, current_autostart);
    let close_to_tray = settings.close_to_tray;
    {
        let mut data = runtime.data.write().await;
        data.settings = settings;
        runtime.persist(&data)?;
    }
    runtime.set_close_to_tray(close_to_tray);
    runtime.scheduler_wakeup.notify_one();
    sync::emit_state(app, runtime, None).await
}

fn validate_backup_json(json: &str) -> AppResult<crate::model::Settings> {
    if json.len() > MAX_BACKUP_BYTES {
        return Err(AppError::BackupTooLarge);
    }
    if contains_secret_key(json) {
        return Err(AppError::InvalidBackup);
    }
    let backup: PreferencesBackup =
        serde_json::from_str(json).map_err(|_| AppError::InvalidBackup)?;
    backup.validate().ok_or(AppError::InvalidBackup)
}

fn preserve_local_autostart(mut imported: Settings, current_autostart: bool) -> Settings {
    imported.start_with_windows = current_autostart;
    imported
}

fn contains_secret_key(json: &str) -> bool {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(json) else {
        return false;
    };
    fn visit(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Object(map) => map.iter().any(|(key, value)| {
                matches!(
                    key.to_ascii_lowercase().as_str(),
                    "token" | "apikey" | "api_key" | "authorization" | "password" | "secret"
                ) || visit(value)
            }),
            serde_json::Value::Array(values) => values.iter().any(visit),
            _ => false,
        }
    }
    visit(&value)
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn reset_cached_data(
    app: AppHandle,
    runtime: State<'_, Arc<AppRuntime>>,
) -> CommandResult<AppSnapshot> {
    public(reset_cached_data_inner(&app, &runtime).await)
}

pub(crate) async fn reset_cached_data_inner(
    app: &AppHandle,
    runtime: &AppRuntime,
) -> AppResult<AppSnapshot> {
    let account_guard = runtime.account_guard.write().await;
    {
        let mut data = runtime.data.write().await;
        // The ledger prevents duplicate THANKS comments, so it survives a cache reset.
        let ledger = std::mem::take(&mut data.thanks_ledger);
        let account_id = data.account.user_id;
        sync::reset_account_state(&mut data);
        data.thanks_ledger = ledger;
        // Keep the ledger's owner for a later key rotation even if reload fails.
        // Profile details and activity remain cleared with the rest of the cache.
        data.account.user_id = account_id;
        runtime.advance_account_generation();
        runtime.persist(&data)?;
    }
    sync::emit_state(app, runtime, None).await?;
    drop(account_guard);
    // The key is untouched: reload account, Buzz and notifications right away.
    sync::synchronize(app, runtime, "cache-reset").await
}

#[cfg(not(native_ui))]
#[tauri::command]
pub async fn clear_account_data(
    app: AppHandle,
    runtime: State<'_, Arc<AppRuntime>>,
) -> CommandResult<AppSnapshot> {
    public(remove_api_key_inner(&app, &runtime).await)
}
