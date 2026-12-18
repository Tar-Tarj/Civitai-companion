use crate::model::{
    AppSnapshot, MAX_VISIBLE_NOTIFICATIONS, NotificationItem, PersistedData, STORAGE_VERSION,
};
use std::{fs::File, io::Read, path::PathBuf};

pub fn local_snapshot() -> Option<AppSnapshot> {
    let path = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        .join("com.civitaicompanion.desktop")
        .join("state-v1.json");
    let mut bytes = Vec::new();
    const LIMIT: u64 = 8 * 1024 * 1024;
    File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > LIMIT {
        return None;
    }
    decode(&bytes)
}

fn decode(bytes: &[u8]) -> Option<AppSnapshot> {
    let data: PersistedData = serde_json::from_slice(bytes).ok()?;
    if data.version != STORAGE_VERSION
        || data.notifications.items.len() > MAX_VISIBLE_NOTIFICATIONS
        || data.settings.clone().validate().is_none()
        || data.account.user_id.is_none()
    {
        return None;
    }
    Some(AppSnapshot::new(&data, false))
}

pub fn matches(n: &NotificationItem, filter: i32) -> bool {
    let kind = n.kind.to_ascii_lowercase();
    let cat = n.category.to_ascii_lowercase();
    let model = kind.starts_with("new-model-")
        || matches!(kind.as_str(), "early-access-complete" | "old-draft");
    match filter {
        0 => true,
        1 => kind.contains("comment") || cat == "comment",
        2 => kind == "followed-by",
        3 => kind.contains("reaction") || cat == "milestone",
        4 => kind.contains("tip"),
        5 => model,
        6 => {
            !model
                && kind != "followed-by"
                && (matches!(cat.as_str(), "update" | "bounty")
                    || matches!(
                        kind.as_str(),
                        "featured-image"
                            | "image-featured"
                            | "beggars-board-rejected"
                            | "beggars-board-expired"
                    )
                    || kind.starts_with("sticker-placement-")
                    || kind.starts_with("remix-gallery-"))
        }
        _ => false,
    }
}

pub fn compact(value: Option<f64>) -> String {
    let Some(n) = value.filter(|n| n.is_finite() && *n > 0.) else {
        return String::new();
    };
    for (scale, unit) in [(1e9, "b"), (1e6, "m"), (1e3, "k"), (1., "")] {
        if n >= scale * 0.9995 || unit.is_empty() {
            let v = n / scale;
            let digits = if v >= 99.95 && !unit.is_empty() { 0 } else { 1 };
            let rounded = format!("{v:.digits$}");
            return format!("{}{unit}", rounded.strip_suffix(".0").unwrap_or(&rounded));
        }
    }
    unreachable!()
}

pub fn can_mark(data: &PersistedData, id: &str) -> bool {
    data.account.token_scope.is_some_and(|s| s & 4_194_304 != 0)
        && data
            .notifications
            .items
            .iter()
            .any(|n| n.id == id && !n.read)
}

pub fn icon(n: &NotificationItem) -> i32 {
    let kind = n.kind.to_ascii_lowercase();
    if kind.starts_with("sticker-placement-") {
        7
    } else if kind.starts_with("remix-gallery-") {
        8
    } else if kind.starts_with("crucible-") {
        9
    } else if kind.contains("article") {
        10
    } else if kind == "collection-update" {
        11
    } else if kind.contains("buzz") || n.category.eq_ignore_ascii_case("buzz") {
        4
    } else if kind == "new-thread-response" {
        1
    } else {
        (1..=6).find(|i| matches(n, *i)).unwrap_or(0)
    }
}

pub fn subtitle(n: &NotificationItem) -> String {
    let time = n
        .created_at
        .as_deref()
        .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
        .map(|t| (chrono::Utc::now() - t.to_utc()).num_minutes().max(0));
    let age = match time {
        Some(m) if m < 60 => format!("{m}m"),
        Some(m) if m < 1440 => format!("{}h", m / 60),
        Some(m) => format!("{}d", m / 1440),
        None => String::new(),
    };
    [age.as_str(), n.comment_preview.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("  ·  ")
}
