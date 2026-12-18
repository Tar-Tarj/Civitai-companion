use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

use atomic_write_file::AtomicWriteFile;
#[cfg(not(native_ui))]
use tauri::{AppHandle, Manager};
use tokio::sync::{Mutex, Notify, RwLock, Semaphore};

use crate::{
    credentials,
    error::{AppError, AppResult},
    model::{PersistedData, STORAGE_VERSION},
};

const STATE_FILE_NAME: &str = "state-v1.json";
const MAX_STATE_BYTES: u64 = 8 * 1024 * 1024;

pub struct AppRuntime {
    pub data: RwLock<PersistedData>,
    /// Credential changes and mutations are exclusive. Only read-only requests may overlap a sync.
    pub account_guard: RwLock<()>,
    pub sync_guard: Mutex<()>,
    pub last_full_sync: std::sync::Mutex<Option<(u64, std::time::Instant)>>,
    /// Serializes thanks comments so a double click cannot post twice.
    pub thanks_guard: Mutex<()>,
    pub scheduler_wakeup: Notify,
    /// In-memory retry clock for optional metadata (thumbnails) and the last good sync, see sync.rs.
    pub metadata_attempts: std::sync::Mutex<std::collections::HashMap<String, std::time::Instant>>,
    pub last_sync_ok: std::sync::Mutex<Option<(u64, std::time::Instant)>>,
    pub image_fetch_guard: Semaphore,
    pub window_guard: Mutex<()>,
    pub tray_epoch: AtomicU64,
    pub resume_view: Mutex<Option<(u64, crate::model::NotificationView)>>,
    pub update_checked: AtomicBool,
    pub pending_sound: Mutex<Option<String>>,
    pub revision: AtomicU64,
    pub badge_count: AtomicUsize,
    pub low_memory: AtomicBool,
    credential_configured: AtomicBool,
    account_generation: AtomicU64,
    close_to_tray: AtomicBool,
    path: PathBuf,
}

impl AppRuntime {
    #[cfg(not(native_ui))]
    pub fn load(app: &AppHandle) -> AppResult<Self> {
        let directory = app
            .path()
            .app_local_data_dir()
            .map_err(|_| AppError::StateRead)?;
        Self::load_from(directory)
    }

    pub fn load_from(directory: PathBuf) -> AppResult<Self> {
        fs::create_dir_all(&directory).map_err(|_| AppError::StateWrite)?;
        let path = directory.join(STATE_FILE_NAME);
        let data = load_data(&path)?;
        Ok(Self::from_data(
            data,
            path,
            credentials::is_configured().unwrap_or(false),
        ))
    }

    #[cfg(native_ui)]
    pub fn offline() -> Self {
        Self::from_data(PersistedData::default(), PathBuf::new(), false)
    }

    fn from_data(data: PersistedData, path: PathBuf, credential_configured: bool) -> Self {
        let close_to_tray = data.settings.close_to_tray;
        Self {
            data: RwLock::new(data),
            account_guard: RwLock::new(()),
            sync_guard: Mutex::new(()),
            last_full_sync: Default::default(),
            thanks_guard: Mutex::new(()),
            scheduler_wakeup: Notify::new(),
            metadata_attempts: Default::default(),
            last_sync_ok: Default::default(),
            image_fetch_guard: Semaphore::new(4),
            window_guard: Mutex::new(()),
            tray_epoch: AtomicU64::new(0),
            resume_view: Mutex::new(None),
            update_checked: AtomicBool::new(false),
            pending_sound: Mutex::new(None),
            revision: AtomicU64::new(0),
            badge_count: AtomicUsize::new(usize::MAX),
            low_memory: AtomicBool::new(false),
            credential_configured: AtomicBool::new(credential_configured),
            account_generation: AtomicU64::new(0),
            close_to_tray: AtomicBool::new(close_to_tray),
            path,
        }
    }

    pub fn persist(&self, data: &PersistedData) -> AppResult<()> {
        save_data(&self.path, data)
    }

    pub fn credential_configured(&self) -> bool {
        self.credential_configured.load(Ordering::Relaxed)
    }

    pub fn account_generation(&self) -> u64 {
        self.account_generation.load(Ordering::Relaxed)
    }

    /// Call while holding data's write lock so snapshots see a consistent epoch.
    pub fn advance_account_generation(&self) {
        self.account_generation.fetch_add(1, Ordering::Relaxed);
    }

    pub fn set_credential_configured(&self, configured: bool) {
        self.credential_configured
            .store(configured, Ordering::Relaxed);
    }

    pub fn close_to_tray(&self) -> bool {
        self.close_to_tray.load(Ordering::Relaxed)
    }

    pub fn set_close_to_tray(&self, enabled: bool) {
        self.close_to_tray.store(enabled, Ordering::Relaxed);
    }
}

fn load_data(path: &Path) -> AppResult<PersistedData> {
    if !path.exists() {
        return Ok(PersistedData::default());
    }
    let metadata = fs::metadata(path).map_err(|_| AppError::StateRead)?;
    if metadata.len() > MAX_STATE_BYTES {
        quarantine_corrupt_state(path)?;
        return Ok(PersistedData::default());
    }
    let bytes = fs::read(path).map_err(|_| AppError::StateRead)?;
    let (data, removed_creator_pulse) = match deserialize_state(&bytes) {
        Ok(data) => data,
        Err(_) => {
            quarantine_corrupt_state(path)?;
            return Ok(PersistedData::default());
        }
    };
    if data.version != STORAGE_VERSION {
        return Err(AppError::UnsupportedState);
    }
    if data.settings.clone().validate().is_none() {
        quarantine_corrupt_state(path)?;
        return Ok(PersistedData::default());
    }
    if removed_creator_pulse {
        save_data(path, &data)?;
    }
    Ok(data)
}

fn deserialize_state(bytes: &[u8]) -> Result<(PersistedData, bool), serde_json::Error> {
    let mut value: serde_json::Value = serde_json::from_slice(bytes)?;
    let removed_creator_pulse = value
        .as_object_mut()
        .is_some_and(|state| state.remove("creatorPulse").is_some());
    serde_json::from_value(value).map(|data| (data, removed_creator_pulse))
}

fn quarantine_corrupt_state(path: &Path) -> AppResult<()> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let backup_name = format!("state-v1.corrupt-{timestamp}-{}.json", std::process::id());
    let backup_path = path.with_file_name(backup_name);
    fs::rename(path, backup_path).map_err(|_| AppError::StateRead)
}

fn save_data(path: &Path, data: &PersistedData) -> AppResult<()> {
    let bytes = serde_json::to_vec(data).map_err(|_| AppError::StateWrite)?;
    if bytes.len() as u64 > MAX_STATE_BYTES {
        return Err(AppError::StateWrite);
    }
    let mut file = AtomicWriteFile::open(path).map_err(|_| AppError::StateWrite)?;
    file.write_all(&bytes).map_err(|_| AppError::StateWrite)?;
    file.commit().map_err(|_| AppError::StateWrite)
}
