use crate::{
    Companion, Entry, OptionRow, badges, feed,
    live::{self, AppHandle, Event},
    model::*,
    pictures::Pictures,
    storage::AppRuntime,
};
use slint::{ComponentHandle, Model, SharedString, VecModel};
use std::{rc::Rc, sync::Arc};
use tray_icon::TrayIcon;

pub struct LedgerPage {
    rows: Vec<BuzzTransactionItem>,
    next: Option<String>,
    first_cursor: Option<String>,
    first_len: usize,
    loaded: usize,
}

#[derive(Default)]
struct Ledger {
    rows: Vec<BuzzTransactionItem>,
    next: Option<String>,
    depth: usize,
    loading: bool,
    offset: f32,
    stale: bool,
    first_len: usize,
    first_cursor: Option<String>,
}

impl Ledger {
    fn apply(&mut self, page: LedgerPage, more: bool, offset: f32, row_height: f32) -> f32 {
        let mut y = offset;
        if more {
            self.depth += page.loaded;
            self.rows.extend(page.rows);
        } else {
            // Preserve the first visible transaction when new rows arrive above it.
            let index = (-offset / row_height).max(0.) as usize;
            if offset < 0.
                && let Some(old) = self.rows.get(index)
                && let Some(new) = page.rows.iter().position(|row| {
                    row.date == old.date
                        && row.kind == old.kind
                        && row.amount == old.amount
                        && row.description == old.description
                        && row.image_url == old.image_url
                })
            {
                y = (offset + (index as f32 - new as f32) * row_height).min(0.);
            }
            self.depth = page.loaded;
            self.first_len = page.first_len;
            self.first_cursor = page.first_cursor;
            self.rows = page.rows;
        }
        self.next = page.next;
        y
    }
}

pub struct View {
    rt: Arc<AppRuntime>,
    app: AppHandle,
    tray: TrayIcon,
    state: AppSnapshot,
    cache: Pictures,
    list: Rc<VecModel<Entry>>,
    urls: Vec<String>,
    ledger: Ledger,
    tabs: [Ledger; 3],
    offsets: [f32; 7],
    request: u64,
    measured: bool,
    decoded: usize,
    failed: usize,
    notice: slint::Timer,
    restore: slint::Timer,
    idle: slint::Timer,
    visible_rows: std::ops::Range<usize>,
}

fn setting(key: &str, title: &str, value: impl Into<SharedString>) -> OptionRow {
    OptionRow {
        key: key.into(),
        title: title.into(),
        value: value.into(),
    }
}

fn choices(s: &Settings) -> Vec<OptionRow> {
    let g = &s.notification_types;
    let sounds = &s.notification_sounds;
    let mut out = vec![];
    for (key, title, b) in [
        ("tray", "Close to tray", s.close_to_tray),
        ("start", "Start with Windows", s.start_with_windows),
        (
            "toast",
            "Windows notifications",
            s.windows_notifications_enabled,
        ),
        ("updates", "Check for releases on startup", s.check_updates),
        ("threads", "Thread replies", s.thread_responses_enabled),
        ("comments", "Comments", g.comments),
        ("followers", "Followers", g.followers),
        ("milestones", "Reaction milestones", g.milestones),
        ("models", "Models", g.models),
        ("collections", "Collections", g.collections),
        ("articles", "Articles", g.articles),
        ("thanks", "Enable THANKS comments", s.thanks_enabled),
    ] {
        out.push(setting(key, title, if b { "On" } else { "Off" }));
    }
    for (key, title, id) in [
        ("activity-sound", "Site activity", &sounds.site_activity),
        ("tip-sound", "Buzz tips", &sounds.tips),
        ("follow-sound", "Followers", &sounds.followers),
    ] {
        out.push(setting(key, title, id.as_deref().unwrap_or("Off")));
    }
    out
}

impl View {
    pub fn new(rt: Arc<AppRuntime>, app: AppHandle, tray: TrayIcon, state: AppSnapshot) -> Self {
        Self {
            rt,
            app,
            tray,
            state,
            cache: Pictures::default(),
            list: Default::default(),
            urls: vec![],
            ledger: Default::default(),
            tabs: Default::default(),
            offsets: [0.; 7],
            request: 0,
            measured: std::env::args().any(|s| s == "--measure"),
            decoded: 0,
            failed: 0,
            notice: slint::Timer::default(),
            restore: Default::default(),
            idle: Default::default(),
            visible_rows: 0..0,
        }
    }

    pub fn init(&mut self, ui: &Companion) {
        ui.set_measuring(self.measured);
        crate::fill(ui, &self.state);
        self.settings(ui);
        badges::update(ui, &self.tray, self.state.notifications.unread_count);
        self.render(ui, 0.);
    }

    fn settings(&self, ui: &Companion) {
        let s = &self.state.settings;
        ui.set_to_tray(s.close_to_tray);
        let (behavior, alerts): (Vec<_>, Vec<_>) = choices(s)
            .into_iter()
            .partition(|row| matches!(row.key.as_str(), "tray" | "start" | "updates" | "threads"));
        ui.set_behavior(Rc::new(VecModel::from(behavior)).into());
        ui.set_choices(Rc::new(VecModel::from(alerts)).into());
        ui.set_message(s.thanks_message.as_str().into());
        ui.set_minutes(s.polling_minutes.to_string().into());
    }

    fn note(&self, ui: &Companion, s: impl Into<SharedString>) {
        self.show_notice(ui, s, std::time::Duration::from_secs(4));
    }

    fn show_notice(
        &self,
        ui: &Companion,
        s: impl Into<SharedString>,
        duration: std::time::Duration,
    ) {
        ui.set_notice(s.into());
        let weak = ui.as_weak();
        self.notice
            .start(slint::TimerMode::SingleShot, duration, move || {
                if let Some(ui) = weak.upgrade() {
                    ui.set_notice("".into());
                }
            });
    }

    fn render(&mut self, ui: &Companion, offset: f32) {
        let mut urls = vec![];
        let mut list = vec![];
        if ui.get_color_index() >= 0 {
            for t in &self.ledger.rows {
                urls.push(t.thumbnail_url.clone().unwrap_or_default());
                let date = chrono::DateTime::parse_from_rfc3339(&t.date)
                    .map(|d| {
                        d.with_timezone(&chrono::Local)
                            .format("%d %b %H:%M")
                            .to_string()
                    })
                    .unwrap_or_default();
                list.push(Entry {
                    title: format!("{:+}   ·   {}", t.amount, t.kind.to_uppercase()).into(),
                    subtitle: format!("{date}   ·   {}", t.description).into(),
                    group: 4,
                    link: t.image_url.clone().unwrap_or_default().into(),
                    ..Default::default()
                });
            }
        } else {
            for n in self
                .state
                .notifications
                .items
                .iter()
                .filter(|n| feed::matches(n, ui.get_filter()))
            {
                urls.push(n.thumbnail_url.clone().unwrap_or_default());
                list.push(Entry {
                    title: if n.text.is_empty() {
                        n.kind.as_str()
                    } else {
                        n.text.as_str()
                    }
                    .into(),
                    subtitle: feed::subtitle(n).into(),
                    group: feed::icon(n),
                    avatar: n.thumbnail_kind.as_deref() == Some("avatar")
                        || n.kind == "followed-by",
                    tip_frame: n.kind == "tip-received",
                    id: n.id.as_str().into(),
                    unread: !n.read,
                    link: n.url.clone().unwrap_or_default().into(),
                    video: n.thumbnail_kind.as_deref() == Some("video"),
                    tip: self.state.settings.thanks_enabled
                        && n.tip_image_id.is_some()
                        && n.tip_user_id.is_some()
                        && n.username.is_some(),
                    thanked: n.thanked,
                    ..Default::default()
                });
            }
        }
        self.list = Rc::new(VecModel::from(list));
        self.urls = urls;
        ui.set_entries(self.list.clone().into());
        self.visible_rows = 0..0;
        self.restore_offset(ui, offset);
    }

    fn restore_offset(&mut self, ui: &Companion, offset: f32) {
        self.restore.stop();
        ui.set_offset(offset);
        // ListView can clamp to the previous model until its first layout.
        if offset < 0. {
            let weak = ui.as_weak();
            self.restore.start(
                slint::TimerMode::SingleShot,
                std::time::Duration::from_millis(24),
                move || {
                    if let Some(ui) = weak.upgrade() {
                        ui.set_offset(offset);
                    }
                },
            );
        }
        self.visible(ui);
    }

    fn visible(&mut self, ui: &Companion) {
        if !ui.get_online()
            || !ui.window().is_visible()
            || ui.window().is_minimized()
            || ui.get_options()
        {
            return;
        }
        let row_height = ui.get_row_height();
        let start = (-ui.get_offset() / row_height).max(0.) as usize;
        let count = (ui.window().size().height as f32 / ui.window().scale_factor() / row_height)
            .ceil() as usize
            + 3;
        let mut needed = vec![];
        let profile = &self.state.account.profile_image_url;
        if !profile.is_empty() && ui.get_avatar_photo().size().width == 0 {
            if let Some(img) = self.cache.get(profile) {
                ui.set_avatar_photo(img)
            } else {
                needed.push(profile.clone());
            }
        }
        let next = start.saturating_sub(2)..(start + count).min(self.urls.len());
        // Keep off-screen bitmaps only in the bounded cache.
        for i in std::mem::replace(&mut self.visible_rows, next.clone()) {
            if !next.contains(&i)
                && let Some(mut row) = self.list.row_data(i)
                && row.loaded
            {
                row.photo = Default::default();
                row.loaded = false;
                self.list.set_row_data(i, row);
            }
        }
        for i in next {
            let url = &self.urls[i];
            if url.is_empty() {
                continue;
            }
            if let Some(mut entry) = self.list.row_data(i)
                && !entry.loaded
            {
                if let Some(img) = self.cache.get(url) {
                    entry.photo = img;
                    entry.loaded = true;
                    self.list.set_row_data(i, entry);
                } else {
                    needed.push(url.clone());
                }
            }
        }
        self.cache.request(needed, &self.rt, &self.app);
        if self.measured {
            let visible = (start..(start + count.saturating_sub(3)).min(self.urls.len()))
                .filter(|i| self.list.row_data(*i).is_some_and(|row| row.loaded))
                .count();
            println!(
                "view={} start={} rows={} ready={visible}",
                ui.get_color_index(),
                start,
                self.urls.len()
            );
        }
    }

    fn fetch_page(&mut self, ui: &Companion, more: bool) {
        let color = match ui.get_color_index() {
            0 => BuzzAccountType::Blue,
            1 => BuzzAccountType::Yellow,
            2 => BuzzAccountType::Green,
            _ => return,
        };
        if self.ledger.loading || (more && self.ledger.next.is_none()) {
            return;
        }
        self.ledger.loading = true;
        self.ledger.stale = false;
        let head = (!more && self.ledger.depth > 1).then(|| {
            (
                self.ledger.rows[..self.ledger.first_len].to_vec(),
                self.ledger.first_cursor.clone(),
            )
        });
        ui.set_ledger_error("".into());
        ui.set_loading(true);
        self.request += 1;
        let (rt, tx, ticket) = (self.rt.clone(), self.app.clone(), self.request);
        let depth = if more { 1 } else { self.ledger.depth.max(1) };
        let mut cursor = if more { self.ledger.next.clone() } else { None };
        let generation = self.state.account_generation;
        tokio::spawn(async move {
            let result = async {
                let mut transactions = Vec::new();
                let guard = rt.account_guard.read().await;
                if generation != rt.account_generation() {
                    return Err(crate::error::AppError::Operation);
                }
                let client = crate::civitai::CivitaiClient::new(crate::credentials::read()?)?;
                live::verify_identity(&rt, &client).await?;
                let user = rt.data.read().await.account.user_id;
                drop(guard);
                let mut first_cursor = None;
                let mut first_len = 0;
                let mut loaded = 0;
                for i in 0..depth {
                    if generation != rt.account_generation() {
                        return Err(crate::error::AppError::Operation);
                    }
                    let page = client
                        .get_buzz_transaction_page(color, cursor.as_deref(), user)
                        .await?;
                    if i == 0 && !more {
                        if let Some((rows, next)) = &head
                            && next.is_some()
                            && *next == page.next_cursor
                            && *rows == page.transactions
                        {
                            return Ok(None);
                        }
                        first_cursor = page.next_cursor.clone();
                        first_len = page.transactions.len();
                    }
                    loaded += 1;
                    transactions.extend(page.transactions);
                    if cursor == page.next_cursor {
                        cursor = None;
                        break;
                    }
                    cursor = page.next_cursor;
                    if cursor.is_none() {
                        break;
                    }
                }
                if generation != rt.account_generation() {
                    return Err(crate::error::AppError::Operation);
                }
                Ok(Some(LedgerPage {
                    rows: transactions,
                    next: cursor,
                    first_cursor,
                    first_len,
                    loaded,
                }))
            }
            .await;
            let _ = tx.send(Event::Ledger(ticket, more, result));
        });
    }

    fn switch(&mut self, ui: &Companion, color: i32) {
        let old = ui.get_color_index();
        if old == color || !(-1..=2).contains(&color) || !ui.get_online() {
            return;
        }
        if old < 0 {
            self.offsets[ui.get_filter() as usize] = ui.get_offset();
        } else {
            self.ledger.offset = ui.get_offset();
            self.ledger.stale |= self.ledger.loading;
            self.ledger.loading = false;
            self.tabs[old as usize] = std::mem::take(&mut self.ledger);
        }
        self.request += 1;
        ui.set_loading(false);
        ui.set_ledger_error("".into());
        ui.set_color_index(color);
        let y = if color >= 0 {
            self.ledger = std::mem::take(&mut self.tabs[color as usize]);
            self.ledger.offset
        } else {
            self.offsets[ui.get_filter() as usize]
        };
        ui.set_has_more(self.ledger.next.is_some());
        self.render(ui, y);
        if color >= 0 && (self.ledger.depth == 0 || self.ledger.stale) {
            self.fetch_page(ui, false);
        } else if color >= 0 && self.measured {
            println!("cached={} rows={}", color, self.ledger.rows.len());
        }
    }

    fn action(&mut self, ui: &Companion, key: String, value: String) {
        match key.as_str() {
            "zoom" => {
                let zoomed = match value.as_str() {
                    "125" => true,
                    "100" => false,
                    _ => return,
                };
                if ui.get_zoomed() == zoomed {
                    return;
                }
                if ui.get_online()
                    && !self.measured
                    && !live::directory().is_ok_and(|dir| live::save_zoom(&dir, zoomed).is_ok())
                {
                    return self.note(ui, "Could not save list zoom");
                }
                let height = ui.get_row_height();
                let offset = ui.get_offset();
                ui.set_zoomed(zoomed);
                let ratio = ui.get_row_height() / height;
                for y in &mut self.offsets {
                    *y *= ratio;
                }
                for tab in &mut self.tabs {
                    tab.offset *= ratio;
                }
                return self.restore_offset(ui, offset * ratio);
            }
            "hidden" => {
                let tx = self.app.clone();
                self.idle.start(
                    slint::TimerMode::SingleShot,
                    std::time::Duration::from_secs(45),
                    move || {
                        let _ = tx.send(Event::Trim);
                    },
                );
                return;
            }
            "shown" => {
                self.idle.stop();
                if ui.get_color_index() >= 0 && self.ledger.stale {
                    self.fetch_page(ui, false);
                }
                badges::update(ui, &self.tray, self.state.notifications.unread_count);
                return self.visible(ui);
            }
            "visible" => {
                if ui.get_color_index() >= 0
                    && self.ledger.stale
                    && ui.window().is_visible()
                    && !ui.window().is_minimized()
                {
                    self.fetch_page(ui, false);
                }
                return self.visible(ui);
            }
            "filter" => {
                let Ok(i @ 0..=6) = value.parse::<i32>() else {
                    return;
                };
                self.offsets[ui.get_filter() as usize] = ui.get_offset();
                ui.set_filter(i);
                return self.render(ui, self.offsets[i as usize]);
            }
            "ledger" => return self.switch(ui, value.parse().unwrap_or(-1)),
            "more" => return self.fetch_page(ui, true),
            "retry" => return self.fetch_page(ui, false),
            "activate" | "read" | "profile" | "open" if self.measured || !ui.get_online() => return,
            "activate" | "read" => {
                let Some(item) = self
                    .state
                    .notifications
                    .items
                    .iter()
                    .find(|n| n.id == value)
                else {
                    return;
                };
                if key == "activate" {
                    let Some(url) = item.url.as_deref() else {
                        return;
                    };
                    if let Err(e) = live::open_link(url) {
                        self.note(ui, e.public_message());
                        return;
                    }
                }
                if ui.get_can_read() && !item.read {
                    let (tx, rt) = (self.app.clone(), self.rt.clone());
                    let generation = self.state.account_generation;
                    tokio::spawn(async move {
                        if let Err(e) = crate::commands::mark_notification_read_inner(
                            &tx, &rt, value, generation,
                        )
                        .await
                            && generation == rt.account_generation()
                        {
                            let _ = tx.send(Event::Notice(e.public_message()));
                        }
                    });
                }
                return;
            }
            "profile" | "open" => {
                let url = if key == "profile" {
                    format!("https://civitai.red/user/{}", self.state.account.username)
                } else {
                    value
                };
                if let Err(e) = live::open_link(&url) {
                    self.note(ui, e.public_message());
                }
                return;
            }
            _ => {}
        }
        if ui.get_busy() || !ui.get_online() || (self.measured && key != "sync") {
            return;
        }
        if key == "read-all" && (!ui.get_can_read() || self.state.notifications.unread_count == 0) {
            return;
        }
        if key == "sync" && self.state.sync.updating {
            return;
        }
        ui.set_busy(true);
        let (tx, rt) = (self.app.clone(), self.rt.clone());
        tokio::spawn(async move {
            let result = live::action(&tx, &rt, &key, value).await;
            let _ = tx.send(Event::Done(result));
        });
    }

    pub fn event(&mut self, ui: &Companion, event: Event) {
        match event {
            Event::Show => {
                ui.invoke_return_to_feed();
                crate::show(ui);
            }
            Event::Action(k, v) => self.action(ui, k, v),
            Event::Notice(s) => self.note(ui, s),
            Event::Done(result) => {
                ui.set_busy(false);
                match result {
                    Ok(s) if !s.is_empty() => {
                        self.show_notice(ui, s, std::time::Duration::from_millis(1200))
                    }
                    Err(e) => self.note(ui, e.public_message()),
                    _ => {}
                }
            }
            Event::State(s) => {
                if s.revision <= self.state.revision && s.revision != 0 {
                    return;
                }
                let changed = s.account_generation != self.state.account_generation
                    || s.account.user_id != self.state.account.user_id;
                let success = s.sync.last_success != self.state.sync.last_success;
                if changed || s.account.profile_image_url != self.state.account.profile_image_url {
                    ui.set_avatar_photo(Default::default());
                }
                if changed {
                    self.request += 1;
                    self.ledger = Ledger::default();
                    self.tabs = Default::default();
                    ui.set_loading(false);
                    ui.set_has_more(false);
                    self.offsets = [0.; 7];
                    self.cache = Pictures::default();
                    ui.set_color_index(-1);
                    ui.set_detail("".into());
                    ui.set_selected(Default::default());
                    ui.set_confirm("".into());
                }
                let update_settings = s.settings != self.state.settings;
                let badge = s.notifications.unread_count != self.state.notifications.unread_count;
                self.state = *s;
                crate::fill(ui, &self.state);
                if update_settings {
                    self.settings(ui);
                }
                if badge {
                    badges::update(ui, &self.tray, self.state.notifications.unread_count);
                }
                if self.state.sync.updating && !changed {
                    return;
                }
                if let Some(error) = &self.state.sync.error {
                    self.note(ui, error.as_str());
                }
                self.cache.retry();
                if success {
                    for tab in &mut self.tabs {
                        tab.stale = true;
                    }
                    self.ledger.stale = true;
                }
                if ui.get_color_index() < 0 {
                    self.render(ui, if changed { 0. } else { ui.get_offset() });
                } else if success && ui.window().is_visible() && !ui.window().is_minimized() {
                    self.fetch_page(ui, false);
                }
                if self.measured {
                    println!(
                        "state success={} rows={} with_media={}",
                        self.state.sync.error.is_none(),
                        self.state.notifications.items.len(),
                        self.state
                            .notifications
                            .items
                            .iter()
                            .filter(|n| n.thumbnail_url.is_some())
                            .count()
                    );
                }
            }
            Event::Trim => {
                if !ui.window().is_visible() {
                    // Retain the first screen for Home, plus references already held by visible rows.
                    self.cache.trim(&self.urls[..self.urls.len().min(12)]);
                    if self.measured {
                        println!("cache trimmed");
                    }
                }
            }
            Event::Photo(url, pixels) => {
                if pixels.is_some() {
                    self.decoded += 1;
                } else {
                    self.failed += 1;
                }
                if self.measured {
                    println!("decoded={} failed={}", self.decoded, self.failed);
                }
                self.cache.complete(url, pixels);
                self.visible(ui);
            }
            Event::Ledger(ticket, more, result) => {
                if self.request != ticket {
                    return;
                }
                ui.set_loading(false);
                self.ledger.loading = false;
                match result {
                    Ok(None) => {}
                    Ok(Some(page)) => {
                        let offset =
                            self.ledger
                                .apply(page, more, ui.get_offset(), ui.get_row_height());
                        ui.set_has_more(self.ledger.next.is_some());
                        self.render(ui, offset);
                        if self.measured {
                            println!(
                                "ledger={} rows={}",
                                ui.get_color_index(),
                                self.ledger.rows.len()
                            );
                        }
                    }
                    Err(e) if self.ledger.rows.is_empty() => {
                        ui.set_ledger_error(e.public_message().into())
                    }
                    Err(e) => self.note(ui, e.public_message()),
                }
            }
        }
    }
}
