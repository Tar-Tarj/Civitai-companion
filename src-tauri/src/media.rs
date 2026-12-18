use std::{sync::OnceLock, time::Duration};

use reqwest::{Client, redirect::Policy};
use url::Url;

use crate::{
    error::{AppError, AppResult},
    security::validate_image_url,
};

const MAX_IMAGE_BYTES: usize = 1024 * 1024;
const IMAGE_HOST: &str = "image.civitai.com";
const IMAGE_BLOB_HOST: &str = "blobs-b2.civitai.com";

// Keep this pool separate from every authenticated request.
fn image_client() -> AppResult<&'static Client> {
    static CLIENT: OnceLock<Result<Client, reqwest::Error>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            Client::builder()
                .connect_timeout(Duration::from_secs(8))
                .timeout(Duration::from_secs(15))
                .redirect(Policy::custom(|attempt| {
                    let url = attempt.url();
                    if attempt.previous().len() < 2 && is_allowed_redirect(url) {
                        attempt.follow()
                    } else {
                        attempt.stop()
                    }
                }))
                .user_agent(concat!(
                    "Civitai-Companion-Desktop/",
                    env!("CARGO_PKG_VERSION")
                ))
                .build()
        })
        .as_ref()
        .map_err(|_| AppError::Operation)
}

pub async fn fetch(value: &str) -> AppResult<Vec<u8>> {
    let normalized = validate_image_url(value).ok_or(AppError::UnsafeUrl)?;
    let url = Url::parse(&normalized).map_err(|_| AppError::UnsafeUrl)?;
    let mut response = image_client()?
        .get(url)
        .send()
        .await
        .map_err(map_network_error)?;
    if !response.status().is_success() {
        return Err(AppError::InvalidResponse);
    }
    if response
        .content_length()
        .is_some_and(|length| length > MAX_IMAGE_BYTES as u64)
    {
        return Err(AppError::InvalidResponse);
    }
    let mime_type = response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .and_then(allowed_mime_type)
        .ok_or(AppError::InvalidResponse)?;
    // One binary IPC response: validated ASCII MIME, NUL, then the original raster bytes.
    let mut bytes = mime_type.as_bytes().to_vec();
    bytes.push(0);
    let header = bytes.len();
    while let Some(chunk) = response.chunk().await.map_err(map_network_error)? {
        if (bytes.len() - header).saturating_add(chunk.len()) > MAX_IMAGE_BYTES {
            return Err(AppError::InvalidResponse);
        }
        bytes.extend_from_slice(&chunk);
    }
    if bytes.len() == header {
        return Err(AppError::InvalidResponse);
    }
    Ok(bytes)
}

fn is_allowed_redirect(url: &Url) -> bool {
    url.scheme() == "https"
        && matches!(url.host_str(), Some(IMAGE_HOST | IMAGE_BLOB_HOST))
        && url.port_or_known_default() == Some(443)
        && url.username().is_empty()
        && url.password().is_none()
}

fn allowed_mime_type(value: &str) -> Option<&'static str> {
    match value
        .split(';')
        .next()?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "image/jpeg" => Some("image/jpeg"),
        "image/png" => Some("image/png"),
        "image/webp" => Some("image/webp"),
        "image/gif" => Some("image/gif"),
        _ => None,
    }
}

fn map_network_error(error: reqwest::Error) -> AppError {
    if error.is_timeout() {
        AppError::Timeout
    } else {
        AppError::Network
    }
}
