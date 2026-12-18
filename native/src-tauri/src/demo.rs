use crate::model::{MAX_VISIBLE_NOTIFICATIONS, NotificationItem, PersistedData};

pub fn sample() -> PersistedData {
    let mut data = PersistedData::default();
    data.settings.check_updates = false;
    data.settings.thanks_enabled = true;
    data.account.username = "MidnightStudio".into();
    data.account.user_id = Some(123);
    data.account.follower_total = Some(12345);
    data.today.followers = 27;
    data.today.followers_complete = true;
    data.buzz.blue = Some(12458.0);
    data.buzz.yellow = Some(3870.0);
    data.buzz.green = Some(215.0);
    data.sync.last_success = Some(crate::model::now_iso());
    let events = [
        (
            "new-comment",
            "Luna left a comment on your image",
            "Love the lighting in this scene!",
        ),
        (
            "tip-received",
            "Atlas sent you 100 Buzz",
            "Midnight in the mountains",
        ),
        ("followed-by", "Nova started following you", ""),
        (
            "new-model-version",
            "Orion published a new model version",
            "Northern Lights · v2.1",
        ),
        (
            "reaction-milestone",
            "Your image reached 100 reactions",
            "After the rain",
        ),
        (
            "image-featured",
            "Your image has been featured",
            "City lights",
        ),
    ];
    data.notifications.unread_count = 18;
    for i in 0..MAX_VISIBLE_NOTIFICATIONS {
        let (kind, text, preview) = events[i % events.len()];
        data.notifications.items.push(NotificationItem {
            id: i.to_string(),
            kind: kind.into(),
            text: if i == 3 { "Orion published a new version of Northern Lights with additional lighting presets and examples".into() } else { text.into() },
            username: (kind == "tip-received").then(|| "Atlas".to_string()),
            tip_user_id: (kind=="tip-received").then_some(123),
            tip_image_id: (kind=="tip-received").then_some(456),
            thanked: i == 7,
            comment_preview: preview.into(),
            read: i >= data.notifications.unread_count,
            created_at: Some(
                (chrono::Utc::now() - chrono::Duration::minutes(2 + i as i64 * 5)).to_rfc3339(),
            ),
            ..Default::default()
        });
    }
    data
}
