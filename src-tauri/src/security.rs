use url::Url;

use crate::error::{AppError, AppResult};

const ALLOWED_APP_HOSTS: [&str; 2] = ["civitai.com", "civitai.red"];
const ALLOWED_API_HOST: &str = "civitai.com";
const ALLOWED_IMAGE_HOST: &str = "image.civitai.com";

pub fn is_allowed_webview_navigation(url: &Url) -> bool {
    let production_origin = (url.scheme() == "tauri" && url.host_str() == Some("localhost"))
        || (matches!(url.scheme(), "http" | "https") && url.host_str() == Some("tauri.localhost"));
    let development_origin = cfg!(debug_assertions)
        && url.scheme() == "http"
        && url.host_str() == Some("127.0.0.1")
        && url.port() == Some(1420);
    production_origin || development_origin
}

pub fn validate_api_url(url: &Url) -> AppResult<()> {
    if url.scheme() != "https"
        || url.host_str() != Some(ALLOWED_API_HOST)
        || url.port_or_known_default() != Some(443)
        || !url.path().starts_with("/api/")
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return Err(AppError::UnsafeUrl);
    }
    Ok(())
}

pub fn validate_external_url(value: &str) -> AppResult<Url> {
    let mut url = Url::parse(value).map_err(|_| AppError::UnsafeUrl)?;
    if url.scheme() != "https"
        || !url.username().is_empty()
        || url.password().is_some()
        || url.port_or_known_default() != Some(443)
        || !url
            .host_str()
            .is_some_and(|host| ALLOWED_APP_HOSTS.contains(&host))
    {
        return Err(AppError::UnsafeUrl);
    }
    url.set_fragment(None);
    Ok(url)
}

pub fn canonical_external_url(value: &str) -> AppResult<Url> {
    let mut url = validate_external_url(value)?;
    url.set_host(Some("civitai.red"))
        .map_err(|_| AppError::UnsafeUrl)?;
    url.set_port(None).map_err(|_| AppError::UnsafeUrl)?;
    Ok(url)
}

pub fn civitai_red_url(value: &str) -> Option<String> {
    let base = Url::parse("https://civitai.com").ok()?;
    let url = base.join(value).ok()?;
    canonical_external_url(url.as_str()).ok().map(Into::into)
}

pub fn notification_external_url(value: &str) -> Option<String> {
    let normalized = civitai_red_url(value)?;
    let mut url = Url::parse(&normalized).ok()?;
    let segments = url.path_segments()?.collect::<Vec<_>>();
    let valid_id = |value: Option<&&str>| {
        value
            .and_then(|value| value.parse::<u64>().ok())
            .is_some_and(|value| value > 0)
    };
    let allowed = match segments.as_slice() {
        ["user", name, ..] => !name.is_empty(),
        ["bounties", "entries", id, ..] => valid_id(Some(id)),
        [route, id, ..]
            if matches!(
                *route,
                "images"
                    | "models"
                    | "posts"
                    | "articles"
                    | "collections"
                    | "reviews"
                    | "bounties"
                    | "challenges"
                    | "comics"
                    | "3d-models"
            ) =>
        {
            valid_id(Some(id))
        }
        _ => false,
    };
    if !allowed {
        return None;
    }
    url.set_query(None);
    Some(url.into())
}

pub fn validate_image_url(value: &str) -> Option<String> {
    if value.len() > 2048 {
        return None;
    }
    let mut url = Url::parse(value).ok()?;
    if url.scheme() != "https"
        || url.host_str() != Some(ALLOWED_IMAGE_HOST)
        || url.port_or_known_default() != Some(443)
        || !url.username().is_empty()
        || url.password().is_some()
    {
        return None;
    }
    url.set_fragment(None);
    Some(url.into())
}
