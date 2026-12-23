use super::{downloads, Aggregator, AppState, CmdResult, Track};
use music_aggregator::image_extension;
use music_storage::ARTWORK_PREFIX;
use reqwest::Url;
use serde::Serialize;
use std::{collections::HashSet, time::Duration};
use tauri::{http, ipc::{InvokeBody, Request}, Manager, State};

pub fn serve(ctx: tauri::UriSchemeContext<'_, tauri::Wry>, request: http::Request<Vec<u8>>, responder: tauri::UriSchemeResponder) {
    let name = request.uri().path().strip_prefix('/').unwrap_or_default();
    if !matches!(ctx.webview_label(), "main" | "mini" | "desktop-lyrics") || request.method() != http::Method::GET
        || name.len() != 64 || !name.bytes().all(|c| c.is_ascii_hexdigit()) {
        responder.respond(http::Response::builder().status(404).body(Vec::<u8>::new()).unwrap());
        return;
    }
    let agg = ctx.app_handle().state::<AppState>().agg.clone();
    let url = format!("{ARTWORK_PREFIX}{name}");
    tauri::async_runtime::spawn_blocking(move || {
        let response = http::Response::builder().header("X-Content-Type-Options", "nosniff");
        let bytes = agg.cached_artwork(&url).unwrap_or_default();
        let response = match image_extension(&bytes) {
            Some(ext) => response.header("Content-Type", if ext == "jpg" { "image/jpeg".into() } else { format!("image/{ext}") })
                .header("Cache-Control", "private, max-age=31536000, immutable"),
            None => response.status(404),
        };
        responder.respond(response.body(bytes).unwrap());
    });
}

fn current(agg: &Aggregator, key: &str) -> CmdResult<Track> {
    agg.audio.current_track().filter(|t| t.key() == key).ok_or_else(|| "歌曲已切换，请重新打开封面管理".into())
}

// Only accept the image CDNs used by our three search providers, not arbitrary webview URLs.
fn high_resolution(s: &str) -> Option<String> {
    let mut url = Url::parse(s).ok()?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() || url.port().is_some() {
        return None;
    }
    match url.domain()? {
        host if host.ends_with(".mzstatic.com") => {
            let path = url.path().replace("/600x600", "/1600x1600");
            url.set_path(&path);
        }
        "y.gtimg.cn" => {
            let path = url.path().replace("T002R500x500", "T002R800x800");
            url.set_path(&path);
        }
        host if host.ends_with(".music.126.net") => url.set_query(Some("param=1600y1600")),
        _ => return None,
    }
    Some(url.into())
}

#[derive(Serialize)]
pub struct Candidate {
    title: String,
    artist: String,
    album: String,
    source: &'static str,
    url: String,
    full: String,
}

#[tauri::command]
pub async fn search_artwork(state: State<'_, AppState>, query: String) -> CmdResult<Vec<Candidate>> {
    let query = query.trim();
    if query.is_empty() || query.chars().count() > 160 { return Err("请输入 1 至 160 个字符的歌名、歌手或专辑名".into()); }
    let search = |source: &'static str| tokio::time::timeout(Duration::from_secs(9), state.agg.scripts.search(source, query, 8));
    let (apple, qq, netease) = tokio::join!(search("apple"), search("qq"), search("netease"));
    let mut seen = HashSet::new();
    let mut results = Vec::new();
    let mut available = false;
    for (source, response) in [("apple", apple), ("qq", qq), ("netease", netease)] {
        let Ok(Ok(tracks)) = response else { continue };
        available = true;
        for track in tracks.into_iter().take(8) {
            let Some(mut url) = track.cover_url else { continue };
            if url.starts_with("http://") { url.insert(4, 's'); }
            let Some(full) = high_resolution(&url) else { continue };
            if !seen.insert(full.clone()) { continue; }
            results.push(Candidate { title: track.title, artist: track.artist, album: track.album, source, url, full });
        }
    }
    if !available { return Err("暂时无法连接封面服务，请检查网络后重试".into()); }
    Ok(results)
}

async fn online(agg: &Aggregator, url: &str) -> CmdResult<Vec<u8>> {
    let full = high_resolution(url).ok_or("不支持的图片来源")?;
    if full != url {
        if let Some(bytes) = agg.fetch_cover(&full, Duration::from_secs(6)).await { return Ok(bytes); }
    }
    agg.fetch_cover(url, Duration::from_secs(8)).await.ok_or_else(|| "图片下载失败，请选择其他封面或稍后重试".into())
}

#[tauri::command]
pub async fn import_artwork(state: State<'_, AppState>, request: Request<'_>) -> CmdResult<()> {
    let key = request.headers().get("x-track-key").and_then(|s| s.to_str().ok()).ok_or("缺少歌曲信息")?;
    let key = percent_encoding::percent_decode_str(key).decode_utf8().map_err(|_| "歌曲信息无效")?;
    let track = current(&state.agg, &key)?;
    let InvokeBody::Raw(bytes) = request.body() else { return Err("未收到图片数据".into()) };
    state.agg.change_artwork(&track, Some(bytes)).map(|_| ()).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn choose_artwork(state: State<'_, AppState>, key: String, url: Option<String>) -> CmdResult<()> {
    let agg = &state.agg;
    let mut track = current(agg, &key)?;
    let bytes = match url {
        Some(url) => {
            let bytes = online(agg, &url).await?;
            track = current(agg, &key)?;
            Some(bytes)
        }
        None => None,
    };
    track.cover_url = agg.change_artwork(&track, bytes.as_deref()).map_err(|e| e.to_string())?;
    if bytes.is_none() {
        let agg = agg.clone();
        tauri::async_runtime::spawn(async move { agg.refresh_cover(None, &track).await; });
    }
    Ok(())
}

#[tauri::command]
pub async fn download_artwork(app: tauri::AppHandle, state: State<'_, AppState>, key: String, url: Option<String>) -> CmdResult<String> {
    let agg = state.agg.clone();
    let track = current(&agg, &key)?;
    let bytes = match url {
        Some(url) => online(&agg, &url).await?,
        None => {
            let art = agg.storage.artwork(&key).map_err(|e| e.to_string())?;
            let remote = art.original.as_deref().or(track.cover_url.as_deref());
            let mut upgraded = None;
            if art.manual.is_none() {
                if let Some(full) = remote.and_then(high_resolution).filter(|s| Some(s.as_str()) != remote) {
                    upgraded = agg.fetch_cover(&full, Duration::from_secs(6)).await;
                }
            }
            match upgraded {
                Some(bytes) => bytes,
                None => agg.cover_bytes(&track).await.ok_or("没有可下载的封面，请重新搜索")?,
            }
        }
    };
    let default = app.path().download_dir().map_err(|_| "请先在设置中选择下载目录")?;
    tauri::async_runtime::spawn_blocking(move || downloads::save_artwork(&agg, default, &track, &bytes))
        .await.map_err(|e| e.to_string())?
}
