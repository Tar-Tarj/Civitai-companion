use std::{
    collections::{BTreeSet, HashSet},
    sync::{Arc, atomic::Ordering},
    time::Duration,
};

#[cfg(native_ui)]
pub(crate) use crate::live::{AppHandle, emit_state};
use chrono::{DateTime, Local, Utc};
#[cfg(not(native_ui))]
use tauri::async_runtime::spawn;
#[cfg(not(native_ui))]
use tauri::{AppHandle, Emitter, Manager};
#[cfg(not(native_ui))]
use tauri_plugin_notification::NotificationExt;
#[cfg(native_ui)]
use tokio::spawn;

use crate::{
    civitai::{CivitaiClient, FetchedNotification, follower_key, notification_category},
    credentials,
    error::{AppError, AppResult},
    model::{
        AppSnapshot, Buzz, BuzzChange, DailyTracker, MAX_KNOWN_NOTIFICATION_IDS,
        MAX_VISIBLE_NOTIFICATIONS, NotificationItem, PersistedData, SyncStatus, TodayState,
        local_date_key, now_iso,
    },
    storage::AppRuntime,
};

const RECENT_NOTIFICATION_LIMIT: usize = 30;
const MAX_NOTIFICATION_PAGES: usize = 10;
#[cfg(not(native_ui))]
const MAX_MUTED_MARKS_PER_SYNC: usize = 5;
const RECONCILE_INTERVAL: Duration = Duration::from_secs(5 * 60);
const METADATA_INTERVAL: Duration = Duration::from_secs(5 * 60);
const THUMBNAIL_BUDGET: Duration = Duration::from_secs(4);
const SYNC_DEADLINE: Duration = Duration::from_secs(30);
const REFRESH_COALESCE: Duration = Duration::from_secs(5);
const NOTIFICATION_LOOKBACK_DAYS: i64 = 5;
const NATIVE_NOTIFICATION_LIFETIME: Duration = Duration::from_secs(4);

pub async fn snapshot(runtime: &AppRuntime) -> AppResult<AppSnapshot> {
    let data = runtime.data.read().await;
    let mut snapshot = AppSnapshot::new(&data, runtime.credential_configured());
    snapshot.account_generation = runtime.account_generation();
    snapshot.revision = runtime.revision.fetch_add(1, Ordering::Relaxed);
    Ok(snapshot)
}

#[cfg(not(native_ui))]
pub async fn emit_state(
    app: &AppHandle,
    runtime: &AppRuntime,
    sound_id: Option<String>,
) -> AppResult<AppSnapshot> {
    let snapshot = snapshot(runtime).await?;
    let unread = snapshot.notifications.unread_count;
    if runtime.badge_count.swap(unread, Ordering::Relaxed) != unread {
        crate::badge_icon::update_notification_badges(app, unread);
    }
    if sound_id.is_none()
        && app
            .get_webview_window("main")
            .is_none_or(|w| !w.is_visible().unwrap_or(true))
    {
        return Ok(snapshot);
    }
    if sound_id.is_some() && app.get_webview_window("main").is_none() {
        let _guard = runtime.window_guard.lock().await;
        if app.get_webview_window("main").is_none() {
            // Only a failed native sound can require a hidden WebView before the first Show.
            *runtime.pending_sound.lock().await = sound_id;
            match crate::build_main_window(app, false) {
                Ok(window) => {
                    crate::set_memory_target(&window, true);
                    crate::schedule_tray_release(app);
                    runtime.badge_count.store(usize::MAX, Ordering::Relaxed);
                }
                Err(_) => *runtime.pending_sound.lock().await = None,
            }
            return Ok(snapshot);
        }
    }
    app.emit(
        "app-state-changed",
        crate::model::StateEvent {
            snapshot: snapshot.clone(),
            sound_id,
        },
    )
    .map_err(|_| AppError::Operation)?;
    Ok(snapshot)
}

pub async fn synchronize(
    app: &AppHandle,
    runtime: &AppRuntime,
    reason: &'static str,
) -> AppResult<AppSnapshot> {
    let _guard = runtime.sync_guard.lock().await;
    let _account_guard = runtime.account_guard.read().await;
    // A burst of manual refreshes (F5, button, tray) right after a good sync adds nothing.
    if matches!(reason, "manual" | "tray") && recently_synced(runtime) {
        return snapshot(runtime).await;
    }
    let started = std::time::Instant::now();
    let attempted_at = now_iso();

    let token = match credentials::read() {
        Ok(token) => {
            runtime.set_credential_configured(true);
            token
        }
        Err(AppError::MissingCredential) => {
            runtime.set_credential_configured(false);
            {
                let mut data = runtime.data.write().await;
                // Also repair stale account caches left by an older build or an
                // externally removed Credential Manager entry.
                if data.account.user_id.is_some()
                    || !data.notifications.items.is_empty()
                    || !data.thanks_ledger.is_empty()
                {
                    reset_account_state(&mut data);
                    runtime.advance_account_generation();
                    runtime.persist(&data)?;
                }
                data.sync = SyncStatus {
                    last_attempt: Some(attempted_at),
                    error: Some("Configure a Civitai API key in Settings.".into()),
                    error_code: Some("NO_AUTH".into()),
                    error_status: 0,
                    updating: false,
                    ..data.sync.clone()
                };
            }
            return emit_state(app, runtime, None).await;
        }
        Err(error) => return Err(error),
    };

    {
        let mut data = runtime.data.write().await;
        if data
            .rate_limit_retry_at
            .is_some_and(|retry_at| retry_at > Utc::now().timestamp_millis())
        {
            data.sync.last_attempt = Some(attempted_at);
            data.sync.error = Some("Civitai rate limit reached. Retrying later.".into());
            data.sync.error_code = Some("RATE_LIMIT".into());
            data.sync.error_status = 429;
            data.sync.updating = false;
            drop(data);
            return emit_state(app, runtime, None).await;
        }
        data.sync.last_attempt = Some(attempted_at.clone());
        data.sync.updating = true;
        data.sync.error = None;
        data.sync.error_code = None;
        data.sync.error_status = 0;
    }
    emit_state(app, runtime, None).await?;

    let result = tokio::time::timeout(SYNC_DEADLINE, async {
        let client = CivitaiClient::new(token)?;
        perform_sync(runtime, &client, reason == "scheduler").await
    })
    .await
    .unwrap_or(Err(AppError::Timeout));
    log_timing(app, "total", started);
    match result {
        Ok((new_items, baseline)) => {
            *runtime
                .last_sync_ok
                .lock()
                .unwrap_or_else(|e| e.into_inner()) =
                Some((runtime.account_generation(), std::time::Instant::now()));
            let (settings, sound_id) = {
                let data = runtime.data.read().await;
                (
                    data.settings.clone(),
                    select_sound(&new_items, &data.settings.notification_sounds, baseline),
                )
            };
            if !baseline && settings.windows_notifications_enabled {
                deliver_native_notifications(app, &new_items);
            }
            let played_in_background = if let Some(sound_id) = sound_id.as_ref() {
                crate::audio::play_notification_sound_async(sound_id.clone()).await
            } else {
                false
            };
            let webview_fallback = if played_in_background { None } else { sound_id };
            emit_state(app, runtime, webview_fallback).await
        }
        Err(error) => {
            {
                let mut data = runtime.data.write().await;
                let (code, status) = error_code_and_status(&error);
                data.sync.error = Some(error.public_message());
                data.sync.error_code = Some(code.into());
                data.sync.error_status = status;
                data.sync.updating = false;
                if matches!(error, AppError::RateLimited) {
                    data.rate_limit_retry_at =
                        Some(Utc::now().timestamp_millis().saturating_add(60_000));
                }
                runtime.persist(&data)?;
            }
            emit_state(app, runtime, None).await
        }
    }
}

async fn perform_sync(
    runtime: &AppRuntime,
    client: &CivitaiClient,
    scheduled: bool,
) -> AppResult<(Vec<NotificationItem>, bool)> {
    let (buzz, unread_count, first_page, identity) = tokio::try_join!(
        client.get_buzz(),
        client.get_unread_count(),
        client.get_notifications_page(None, RECENT_NOTIFICATION_LIMIT),
        client.get_identity(),
    )?;

    #[cfg(native_ui)]
    {
        let id = identity
            .user_id
            .filter(|id| *id > 0)
            .ok_or(AppError::InvalidResponse)?;
        let mut data = runtime.data.write().await;
        if data.account.user_id.is_some_and(|old| old != id) {
            reset_account_state(&mut data);
            runtime.advance_account_generation();
            runtime.persist(&data)?;
        }
    }
    let (
        tracker,
        settings,
        previous_buzz,
        previous_items,
        prior_daily,
        last_success,
        previous_count,
        same_account,
    ) = {
        let data = runtime.data.read().await;
        (
            data.notification_tracker.clone(),
            data.settings.clone(),
            data.buzz.clone(),
            data.notifications.items.clone(),
            data.daily_tracker.clone(),
            data.sync.last_success.clone(),
            data.notifications.unread_count,
            identity.user_id.is_some() && data.account.user_id == identity.user_id,
        )
    };
    let mut all_items = first_page.items;
    let mut cursor = first_page.next_cursor;
    let known = tracker.known_ids.iter().cloned().collect::<HashSet<_>>();
    let cutoff = Utc::now() - chrono::Duration::days(NOTIFICATION_LOOKBACK_DAYS);
    let today = local_date_key();
    let all_groups =
        settings.thread_responses_enabled && settings.notification_types == Default::default();
    let fresh = runtime
        .last_full_sync
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .is_some_and(|(generation, at)| {
            generation == runtime.account_generation() && at.elapsed() < RECONCILE_INTERVAL
        });
    let tail = if scheduled
        && all_groups
        && fresh
        && tracker.initialized
        && same_account
        && prior_daily.complete
        && prior_daily.date == today
        && cursor.is_some()
    {
        cached_tail(&all_items, &previous_items, previous_count, unread_count)
    } else {
        None
    };
    for _ in 1..MAX_NOTIFICATION_PAGES {
        if tail.is_some() {
            break;
        }
        let found_known = all_items.iter().any(|item| known.contains(&item.public.id));
        let reached_cutoff = all_items
            .iter()
            .filter_map(notification_time)
            .min()
            .is_some_and(|time| time <= cutoff);
        if cursor.is_none() || (tracker.initialized && found_known && reached_cutoff) {
            break;
        }
        let page = client
            .get_notifications_page(cursor.as_deref(), RECENT_NOTIFICATION_LIMIT)
            .await?;
        all_items.extend(page.items);
        cursor = page.next_cursor;
    }
    #[cfg(native_ui)]
    let muted_unread = apply_local_reads(&mut all_items, &previous_items, &settings);
    #[cfg(not(native_ui))]
    let muted_unread = {
        let mut muted_unread = 0;
        let mut muted_failed = false;
        for item in all_items.iter_mut().filter(|item| {
            !item.public.read
                && !settings.notification_types.allows(&item.public)
                && (settings.thread_responses_enabled || item.public.kind != "new-thread-response")
        }) {
            muted_unread += 1;
            if !muted_failed && muted_unread <= MAX_MUTED_MARKS_PER_SYNC {
                match client.mark_notification_read(&item.public.id).await {
                    Ok(()) => item.public.read = true,
                    Err(_) => muted_failed = true,
                }
            }
        }
        muted_unread
    };
    apply_cached_thumbnails(&mut all_items, &previous_items);
    // Only the notifications still without a picture, each at most once per METADATA_INTERVAL,
    // and never longer than THUMBNAIL_BUDGET: a missing thumbnail must not delay the refresh.
    let mut enrichment = {
        let now = std::time::Instant::now();
        let key = runtime.account_generation();
        let mut attempts = runtime
            .metadata_attempts
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        attempts.retain(|_, at| now.saturating_duration_since(*at) < METADATA_INTERVAL);
        all_items
            .iter()
            .filter(|item| item.public.thumbnail_url.is_none())
            .filter(|item| metadata_due(&mut attempts, format!("{key}:{}", item.public.id), now))
            .cloned()
            .collect::<Vec<_>>()
    };
    let thumbnails = async {
        if !enrichment.is_empty() {
            let _ = tokio::time::timeout(THUMBNAIL_BUDGET, client.add_thumbnails(&mut enrichment))
                .await;
        }
    };
    #[cfg(not(native_ui))]
    thumbnails.await;
    #[cfg(native_ui)]
    let (_, follower_total) = tokio::join!(thumbnails, async {
        // Refresh on manual/full syncs and new follows, never on a credential check.
        if scheduled
            && fresh
            && same_account
            && !all_items
                .iter()
                .any(|n| n.public.kind == "followed-by" && !known.contains(&n.public.id))
        {
            return None;
        }
        tokio::time::timeout(
            Duration::from_secs(3),
            client.follower_total(&identity.username),
        )
        .await
        .ok()
        .flatten()
    });
    if !enrichment.is_empty() {
        let found = enrichment
            .into_iter()
            .filter(|item| item.public.thumbnail_url.is_some())
            .map(|item| (item.public.id.clone(), item.public))
            .collect::<std::collections::HashMap<_, _>>();
        for item in &mut all_items {
            if let Some(media) = found.get(&item.public.id) {
                item.public.thumbnail_url.clone_from(&media.thumbnail_url);
                item.public.thumbnail_kind.clone_from(&media.thumbnail_kind);
            }
        }
    }

    let baseline = !tracker.initialized;
    let new_items = if baseline {
        Vec::new()
    } else {
        announceable_items(
            &all_items,
            &known,
            &settings,
            announce_since(cutoff, last_success),
        )
    };
    let known_ids = merge_known_ids(&tracker.known_ids, &all_items);
    let mut filtered = visible_items(&all_items, &settings, cutoff);
    if let Some(start) = tail {
        let remaining = MAX_VISIBLE_NOTIFICATIONS.saturating_sub(filtered.len());
        filtered.extend(
            previous_items[start..]
                .iter()
                .filter(|item| {
                    item.created_at
                        .as_deref()
                        .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
                        .is_some_and(|time| time >= cutoff)
                })
                .take(remaining)
                .cloned(),
        );
    }
    let ignored_unread = all_items
        .iter()
        .filter(|item| {
            !settings.thread_responses_enabled
                && item.public.kind == "new-thread-response"
                && !item.public.read
        })
        .map(|item| item.public.id.as_str())
        .collect::<HashSet<_>>()
        .len();

    let mut follower_keys = if prior_daily.date == today {
        prior_daily.follower_keys
    } else {
        BTreeSet::new()
    };
    for item in &all_items {
        if notification_time(item).is_some_and(is_today)
            && let Some(key) = follower_key(item)
        {
            follower_keys.insert(key);
        }
    }
    let daily_complete = tail.is_some()
        || cursor.is_none()
        || all_items
            .iter()
            .filter_map(notification_time)
            .min()
            .is_some_and(|time| time.date_naive() < Local::now().date_naive());
    let now = now_iso();
    let buzz_change = positive_buzz_change(&previous_buzz, &buzz, &now);
    let unread_count = unread_count.saturating_sub(ignored_unread + muted_unread);

    {
        let mut data = runtime.data.write().await;
        #[cfg(native_ui)]
        {
            data.account.follower_total = follower_total.or(if same_account {
                data.account.follower_total
            } else {
                None
            });
        }
        data.account.user_id = identity.user_id;
        data.account.username = identity.username;
        data.account.token_scope = identity.token_scope;
        data.account.profile_image_url = identity.profile_image_url;
        data.buzz = buzz;
        data.buzz_change = buzz_change;
        data.today = TodayState {
            date: today.clone(),
            followers: follower_keys.len(),
            followers_complete: daily_complete,
        };
        data.notifications.unread_count = unread_count;
        data.notifications.items = merge_cached_thumbnails(filtered, &previous_items);
        data.notification_tracker.initialized = true;
        data.notification_tracker.known_ids = known_ids;
        data.daily_tracker = DailyTracker {
            date: today,
            follower_keys,
            complete: daily_complete,
        };
        data.rate_limit_retry_at = None;
        data.sync = SyncStatus {
            last_success: Some(now),
            last_attempt: data.sync.last_attempt.clone(),
            error: None,
            error_code: None,
            error_status: 0,
            initialized: true,
            updating: false,
        };
        runtime.persist(&data)?;
    }
    if tail.is_none() {
        *runtime
            .last_full_sync
            .lock()
            .unwrap_or_else(|err| err.into_inner()) =
            all_groups.then(|| (runtime.account_generation(), std::time::Instant::now()));
    }
    Ok((new_items, baseline))
}

// Reuse only an aligned suffix. Changes to older unread counts require full paging.
fn cached_tail(
    page: &[FetchedNotification],
    previous: &[NotificationItem],
    old_unread: usize,
    unread: usize,
) -> Option<usize> {
    if page.len() != RECENT_NOTIFICATION_LIMIT || previous.len() <= page.len() {
        return None;
    }
    let offset = page.iter().position(|x| x.public.id == previous[0].id)?;
    let overlap = page.len() - offset;
    if page[offset..]
        .iter()
        .zip(previous)
        .any(|(a, b)| a.public.id != b.id)
        || page[..offset]
            .iter()
            .any(|x| previous.iter().any(|p| p.id == x.public.id))
    {
        return None;
    }
    let old_head = previous[..overlap].iter().filter(|x| !x.read).count();
    let new_head = page.iter().filter(|x| !x.public.read).count();
    (old_unread.checked_sub(old_head)? == unread.checked_sub(new_head)?).then_some(overlap)
}

pub async fn test_connection() -> AppResult<(String, Option<i64>)> {
    let client = CivitaiClient::new(credentials::read()?)?;
    let (identity, _, _) = tokio::try_join!(
        client.get_identity(),
        client.get_buzz(),
        client.get_unread_count(),
    )?;
    Ok((identity.username, identity.token_scope))
}

fn recently_synced(runtime: &AppRuntime) -> bool {
    runtime
        .last_sync_ok
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some_and(|(generation, at)| {
            generation == runtime.account_generation() && at.elapsed() < REFRESH_COALESCE
        })
}

fn metadata_due(
    attempts: &mut std::collections::HashMap<String, std::time::Instant>,
    key: String,
    now: std::time::Instant,
) -> bool {
    match attempts.get(&key) {
        Some(at) if now.saturating_duration_since(*at) < METADATA_INTERVAL => false,
        _ => {
            attempts.insert(key, now);
            true
        }
    }
}

fn log_timing(_app: &AppHandle, _label: &str, _since: std::time::Instant) {}

/// Oldest creation time worth a toast: the server sometimes re-serves old notifications that are not in
/// `known_ids`, so only items created since the previous successful sync (30 min of slack) count as new.
fn announce_since(cutoff: DateTime<Utc>, last_success: Option<String>) -> DateTime<Utc> {
    last_success
        .and_then(|value| DateTime::parse_from_rfc3339(&value).ok())
        .map_or(cutoff, |time| {
            cutoff.max(time.with_timezone(&Utc) - chrono::Duration::minutes(30))
        })
}

#[cfg(native_ui)]
fn apply_local_reads(
    items: &mut [FetchedNotification],
    previous: &[NotificationItem],
    settings: &crate::model::Settings,
) -> usize {
    // Local reads have no server receipt. A reused ID with a new date is a new event.
    let mut marked = HashSet::new();
    for item in items.iter_mut().map(|n| &mut n.public) {
        if item.read || (!settings.thread_responses_enabled && item.kind == "new-thread-response") {
            continue;
        }
        let prior = previous
            .iter()
            .find(|old| old.id == item.id && old.created_at == item.created_at);
        if prior.map_or_else(|| !settings.notification_types.allows(item), |old| old.read) {
            item.read = true;
            marked.insert(item.id.as_str());
        }
    }
    marked.len()
}

fn visible_items(
    all_items: &[FetchedNotification],
    settings: &crate::model::Settings,
    cutoff: DateTime<Utc>,
) -> Vec<NotificationItem> {
    all_items
        .iter()
        .filter(|item| {
            settings.thread_responses_enabled || item.public.kind != "new-thread-response"
        })
        .filter(|item| notification_time(item).is_some_and(|time| time >= cutoff))
        .map(|item| item.public.clone())
        .take(MAX_VISIBLE_NOTIFICATIONS)
        .collect()
}

/// Items worth a toast and a sound: unseen, in an enabled group, and created at or after `cutoff`.
/// Paging deeper as the window slides surfaces unseen notifications older than the window; they are
/// not listed, so announcing them would show events the user cannot find.
fn announceable_items(
    all_items: &[FetchedNotification],
    known: &HashSet<String>,
    settings: &crate::model::Settings,
    cutoff: DateTime<Utc>,
) -> Vec<NotificationItem> {
    all_items
        .iter()
        .filter(|item| !known.contains(&item.public.id))
        .filter(|item| notification_time(item).is_some_and(|time| time >= cutoff))
        .filter(|item| settings.notification_types.allows(&item.public))
        .filter(|item| {
            settings.thread_responses_enabled || item.public.kind != "new-thread-response"
        })
        .map(|item| item.public.clone())
        .collect()
}

fn merge_known_ids(previous: &[String], fetched: &[FetchedNotification]) -> Vec<String> {
    let mut result = Vec::new();
    let mut seen = HashSet::new();
    for id in fetched
        .iter()
        .map(|item| item.public.id.clone())
        .chain(previous.iter().cloned())
    {
        if seen.insert(id.clone()) {
            result.push(id);
        }
        if result.len() >= MAX_KNOWN_NOTIFICATION_IDS {
            break;
        }
    }
    result
}

fn merge_cached_thumbnails(
    mut current: Vec<NotificationItem>,
    previous: &[NotificationItem],
) -> Vec<NotificationItem> {
    for item in &mut current {
        if item.thumbnail_url.is_some() {
            continue;
        }
        if let Some(prior) = previous.iter().find(|prior| prior.id == item.id) {
            item.thumbnail_url.clone_from(&prior.thumbnail_url);
            item.thumbnail_kind.clone_from(&prior.thumbnail_kind);
        }
    }
    current
}

fn apply_cached_thumbnails(current: &mut [FetchedNotification], previous: &[NotificationItem]) {
    for item in current {
        if item.public.thumbnail_url.is_some() {
            continue;
        }
        if let Some(prior) = previous
            .iter()
            .find(|prior| prior.id == item.public.id && prior.thumbnail_kind.is_some())
        {
            item.public.thumbnail_url.clone_from(&prior.thumbnail_url);
            item.public.thumbnail_kind.clone_from(&prior.thumbnail_kind);
        }
    }
}

fn notification_time(item: &FetchedNotification) -> Option<DateTime<Utc>> {
    item.public
        .created_at
        .as_deref()
        .and_then(|value| DateTime::parse_from_rfc3339(value).ok())
        .map(|value| value.with_timezone(&Utc))
}

fn is_today(time: DateTime<Utc>) -> bool {
    time.with_timezone(&Local).date_naive() == Local::now().date_naive()
}

fn positive_buzz_change(before: &Buzz, after: &Buzz, at: &str) -> BuzzChange {
    let blue = positive_delta(before.blue, after.blue);
    let yellow = positive_delta(before.yellow, after.yellow);
    let green = positive_delta(before.green, after.green);
    BuzzChange {
        blue,
        yellow,
        green,
        at: (blue > 0.0 || yellow > 0.0 || green > 0.0).then(|| at.into()),
    }
}

fn positive_delta(before: Option<f64>, after: Option<f64>) -> f64 {
    match (before, after) {
        (Some(before), Some(after)) => {
            let delta = after - before;
            if delta.is_finite() {
                delta.max(0.0)
            } else {
                0.0
            }
        }
        _ => 0.0,
    }
}

fn error_code_and_status(error: &AppError) -> (&'static str, u16) {
    match error {
        AppError::MissingCredential => ("NO_AUTH", 0),
        AppError::Timeout => ("TIMEOUT", 0),
        AppError::Network => ("NETWORK", 0),
        AppError::Unauthorized => ("UNAUTHORIZED", 401),
        AppError::Forbidden => ("FORBIDDEN", 403),
        AppError::RateLimited => ("RATE_LIMIT", 429),
        AppError::ServiceUnavailable => ("SERVICE_UNAVAILABLE", 503),
        _ => ("API_ERROR", 0),
    }
}

fn select_sound(
    items: &[NotificationItem],
    sounds: &crate::model::NotificationSounds,
    baseline: bool,
) -> Option<String> {
    if baseline {
        return None;
    }
    let mut selected: Option<(usize, String)> = None;
    for item in items {
        let category = notification_category(item);
        let (priority, sound) = match category {
            "tip" => (0, sounds.tips.as_ref()),
            "comment" => (1, sounds.site_activity.as_ref()),
            "submissionUpdate" => (2, sounds.site_activity.as_ref()),
            "follower" => (3, sounds.followers.as_ref()),
            "reactionMilestone" => (4, sounds.site_activity.as_ref()),
            _ => (5, sounds.site_activity.as_ref()),
        };
        if let Some(sound) = sound
            && selected
                .as_ref()
                .is_none_or(|(current_priority, _)| priority < *current_priority)
        {
            selected = Some((priority, sound.clone()));
        }
    }
    selected.map(|(_, sound)| sound)
}

fn deliver_native_notifications(app: &AppHandle, items: &[NotificationItem]) {
    let Some((title, body)) = native_notification_content(items) else {
        return;
    };
    #[cfg(not(native_ui))]
    {
        let app_id = app.config().identifier.clone();
        clear_native_notification_history(&app_id);
        let _ = app.notification().builder().title(title).body(body).show();
    }
    #[cfg(native_ui)]
    {
        if std::env::args().any(|arg| arg == "--measure") {
            return;
        }
        let sender = app.clone();
        clear_native_notification_history(crate::live::ID);
        if tauri_winrt_notification::Toast::new(crate::live::ID)
            .title(&title)
            .text1(&body)
            .sound(None)
            .on_activated(move |_| {
                let _ = sender.send(crate::live::Event::Show);
                Ok(())
            })
            .show()
            .is_err()
        {
            let _ = app.send(crate::live::Event::Notice(
                "Could not display Windows notification".into(),
            ));
            return;
        }
    }
    schedule_native_notification_clear(app);
}

fn native_notification_content(items: &[NotificationItem]) -> Option<(String, String)> {
    match items {
        [] => None,
        [item] => {
            let title = match notification_category(item) {
                "follower" => "New follower",
                "comment" => "New comment",
                "reactionMilestone" => "Reaction milestone",
                "tip" => "Buzz tip received",
                "submissionUpdate" => "Civitai update",
                _ => "Civitai notification",
            };
            let mut body = item.comment_preview.as_str();
            if body.is_empty() {
                body = &item.text;
            }
            Some((title.into(), body.chars().take(180).collect::<String>()))
        }
        _ => Some((
            "Civitai Companion".into(),
            format!("{} new notifications", items.len()),
        )),
    }
}

fn schedule_native_notification_clear(_app: &AppHandle) {
    #[cfg(not(native_ui))]
    let app_id = _app.config().identifier.clone();
    #[cfg(native_ui)]
    let app_id = crate::live::ID.to_string();
    // An older batch must not dismiss a more recent alert.
    static LAST_BATCH: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let batch = LAST_BATCH.fetch_add(1, Ordering::Relaxed) + 1;
    spawn(async move {
        tokio::time::sleep(NATIVE_NOTIFICATION_LIFETIME).await;
        if LAST_BATCH.load(Ordering::Relaxed) == batch {
            clear_native_notification_history(&app_id);
        }
    });
}

#[cfg(target_os = "windows")]
fn clear_native_notification_history(app_id: &str) {
    use windows::{UI::Notifications::ToastNotificationManager, core::HSTRING};

    if let Ok(history) = ToastNotificationManager::History() {
        let _ = history.ClearWithId(&HSTRING::from(app_id));
    }
}

#[cfg(not(target_os = "windows"))]
fn clear_native_notification_history(_app_id: &str) {}

pub fn start_scheduler(app: AppHandle, runtime: Arc<AppRuntime>) {
    spawn(async move {
        loop {
            let minutes = runtime.data.read().await.settings.polling_minutes;
            let wait = Duration::from_secs_f64((minutes * 60.0).max(60.0));
            tokio::select! {
                () = tokio::time::sleep(wait) => {
                    let _ = synchronize(&app, &runtime, "scheduler").await;
                }
                () = runtime.scheduler_wakeup.notified() => {}
            }
        }
    });
}

pub fn reset_account_state(data: &mut PersistedData) {
    let settings = data.settings.clone();
    *data = PersistedData::default();
    data.settings = settings;
}
