use crate::{
    live::{AppHandle, Event},
    media,
    storage::AppRuntime,
};
use image::{ImageReader, RgbaImage};
use slint::Image;
use std::{
    collections::{HashSet, VecDeque},
    io::Cursor,
    sync::Arc,
};

const CAP: usize = 320;
const EDGE: u32 = 72;

fn decode(payload: &[u8]) -> Option<RgbaImage> {
    let bytes = payload.get(payload.iter().position(|c| *c == 0)? + 1..)?;
    let mut reader = ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(24 * 1024 * 1024);
    reader.limits(limits);
    let raster = reader.decode().ok()?;
    Some(raster.thumbnail(EDGE, EDGE).into_rgba8())
}

async fn fetch(url: &str) -> Option<RgbaImage> {
    let payload = media::fetch(url).await.ok()?;
    tokio::task::spawn_blocking(move || decode(&payload))
        .await
        .ok()?
}

#[derive(Default)]
pub struct Pictures {
    ready: VecDeque<(String, Image)>,
    pending: HashSet<String>,
    failed: HashSet<String>,
}

impl Pictures {
    pub fn get(&mut self, url: &str) -> Option<Image> {
        let i = self.ready.iter().position(|(key, _)| key == url)?;
        let entry = self.ready.remove(i)?;
        let img = entry.1.clone();
        self.ready.push_back(entry);
        Some(img)
    }

    pub fn complete(&mut self, url: String, raster: Option<RgbaImage>) {
        if !self.pending.remove(&url) {
            return;
        }
        if let Some(data) = raster {
            let pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                data.as_raw(),
                data.width(),
                data.height(),
            );
            if self.ready.len() >= CAP {
                self.ready.pop_front();
            }
            self.ready.push_back((url, Image::from_rgba8(pixels)));
        } else {
            self.failed.insert(url);
        }
    }

    pub fn trim(&mut self, keep: &[String]) {
        self.ready.retain(|(url, _)| keep.contains(url));
        self.pending.clear();
        self.failed.clear();
    }

    pub fn retry(&mut self) {
        self.failed.clear();
    }
    pub fn request(&mut self, urls: Vec<String>, rt: &Arc<AppRuntime>, app: &AppHandle) {
        for url in &urls {
            if self.pending.len() >= 4 {
                break;
            }
            if url.is_empty()
                || self.failed.contains(url)
                || self.ready.iter().any(|(key, _)| key == url)
                || !self.pending.insert(url.clone())
            {
                continue;
            }
            let (url, rt, app) = (url.clone(), rt.clone(), app.clone());
            tokio::spawn(async move {
                let Ok(_slot) = rt.image_fetch_guard.acquire().await else {
                    return;
                };
                let bitmap = fetch(&url).await;
                let _ = app.send(Event::Photo(url, bitmap));
            });
        }
    }
}
