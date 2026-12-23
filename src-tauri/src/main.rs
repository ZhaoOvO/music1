#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alist_scan;
mod artwork;
mod downloads;
mod hotkeys;
mod lyric_tools;
mod lyric_unlock;
mod network;
mod output;
mod profile;
#[cfg(windows)]
mod single_instance;
mod system;
mod volume;
mod web_player;

use music_agent::AgentCopilot;
use music_aggregator::{Aggregator, AggregatorError, PlayOptions};
use music_alist::AlistConnector;
use music_audio::AudioEngine;
use music_model::{
    AppConfig, CachedEntry, LyricBundle, PlayerStatus, Playlist, QrLoginPoll, QrLoginSession,
    Quality, TopList, Track, UnifiedTrackGroup,
};
use music_script::{PluginMeta, ScriptHost};
use music_storage::Storage;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Emitter, Manager, State, WindowEvent};

struct AppState {
    agg: Aggregator,
    profile: profile::Profile,
}

type CmdResult<T> = std::result::Result<T, String>;

#[tauri::command]
async fn search_unified(
    state: State<'_, AppState>,
    query: String,
    sources: Option<Vec<String>>,
) -> CmdResult<Vec<UnifiedTrackGroup>> {
    state
        .agg
        .search_unified(&query, sources)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_toplists(state: State<'_, AppState>) -> CmdResult<Vec<TopList>> {
    state
        .agg
        .list_all_toplists()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn resolve_playlist(
    state: State<'_, AppState>,
    source: String,
    id_or_url: String,
) -> CmdResult<Playlist> {
    state
        .agg
        .resolve_playlist(&source, &id_or_url)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn play_track(
    state: State<'_, AppState>,
    track: Track,
    options: PlayOptions,
) -> CmdResult<(PlayerStatus, Option<String>)> {
    let notice = report_playback(state.agg.play_track(&track, options).await)?;
    Ok((state.agg.audio.status(), notice))
}

fn report_playback<T: Default>(result: music_aggregator::Result<T>) -> CmdResult<T> {
    match result {
        Ok(value) => Ok(value),
        Err(AggregatorError::Superseded) => Ok(T::default()),
        Err(AggregatorError::Audio(music_audio::AudioError::Device(reason))) => {
            Err(format!("播放设备不可用：{reason}。请检查系统音频输出。"))
        }
        Err(e) => Err(e.to_string()),
    }
}

#[tauri::command]
async fn inspect_source(state: State<'_, AppState>, track: Track) -> CmdResult<music_aggregator::Inspection> {
    state.agg.inspect_source(&track).await.map_err(|e| e.to_string())
}

#[tauri::command]
async fn source_options(
    state: State<'_, AppState>,
    track: Track,
    exclude: std::collections::HashSet<String>,
) -> CmdResult<Vec<Track>> {
    state
        .agg
        .source_options(&track, exclude)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn queue_next(
    state: State<'_, AppState>,
    track: Track,
    alternatives: Vec<Track>,
) -> CmdResult<PlayerStatus> {
    state
        .agg
        .queue_next(track, alternatives)
        .map_err(|e| e.to_string())?;
    Ok(state.agg.audio.status())
}

#[tauri::command]
fn move_queued(state: State<'_, AppState>, from: usize, to: usize) -> CmdResult<PlayerStatus> {
    state.agg.move_queued(from, to).map_err(|e| e.to_string())?;
    Ok(state.agg.audio.status())
}

#[tauri::command]
fn set_quality(state: State<'_, AppState>, quality: Quality) -> CmdResult<()> {
    state.agg.storage.update_config(|cfg| cfg.preferred_quality = quality)
        .map_err(|e| e.to_string())
}

async fn control(app: &tauri::AppHandle, agg: &Aggregator, action: &str, value: Option<f64>) -> CmdResult<()> {
    let audio = &agg.audio;
    match action {
        "pause" => audio.pause(),
        "resume" | "toggle" => {
            let status = audio.status();
            if action == "toggle" && status.playing {
                audio.pause();
            } else if let Some(t) = status.current_track {
                if status.active_source.is_none()
                    || (!status.playing
                        && status.duration_sec > 0.0
                        && status.position_sec >= status.duration_sec)
                {
                    report_playback(agg.play_queued(status.queue_index, &t).await)?;
                } else {
                    audio.resume();
                }
            }
        }
        "stop" => audio.stop(),
        "volume" => audio.set_volume(value.unwrap_or(0.85) as f32),
        "seek" => audio
            .seek(value.ok_or("缺少播放时间")?)
            .map_err(|e| e.to_string())?,
        "mode" => audio.cycle_mode(),
        "remove" => agg
            .remove_queued(value.ok_or("请选择要移除的歌曲")? as usize)
            .map_err(|e| e.to_string())?,
        "next" | "prev" => {
            if let Some((i, track)) = audio.queue_target(if action == "next" { 1 } else { -1 }) {
                report_playback(agg.play_queued(i, &track).await)?;
            }
        }
        _ => return Err("不支持的播放操作".into()),
    }
    if matches!(action, "seek" | "pause" | "resume" | "toggle" | "stop") {
        let _ = app.emit("lyric-sync", ());
    }
    Ok(())
}

#[tauri::command]
async fn player_control(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    volume: State<'_, volume::Feedback>,
    action: String,
    value: Option<f64>,
) -> CmdResult<PlayerStatus> {
    control(&app, &state.agg, &action, value).await?;
    let status = state.agg.audio.status();
    if action == "volume" {
        let level = if status.direct && status.volume > 0.0 { 1.0 } else { status.volume };
        volume.send_replace((level * 100.0).round() as u8);
    }
    Ok(status)
}

#[tauri::command]
async fn get_player_status(state: State<'_, AppState>) -> CmdResult<PlayerStatus> {
    Ok(state.agg.audio.status())
}

#[tauri::command]
fn player_progress(state: State<'_, AppState>) -> (f64, Option<u32>) {
    state.agg.audio.progress()
}

#[tauri::command]
fn lyric_clock(state: State<'_, AppState>) -> (f64, bool, bool) {
    state.agg.audio.lyric_clock()
}

#[tauri::command]
fn visualizer_frame(state: State<'_, AppState>, mode: u8) -> Option<(f32, Vec<u8>)> {
    state.agg.audio.visualizer_frame(mode)
}

#[tauri::command]
fn set_loop_range(app: tauri::AppHandle, state: State<'_, AppState>, key: String, range: Option<[f64; 2]>) -> CmdResult<PlayerStatus> {
    state.agg.audio.set_loop_range(&key, range).map_err(|e| e.to_string())?;
    let _ = app.emit("lyric-sync", ());
    Ok(state.agg.audio.status())
}

fn saved_lyrics(agg: &Aggregator, track: &Track) -> CmdResult<Option<LyricBundle>> {
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Saved { Plain(String), Bundle(LyricBundle) }
    let saved = agg.storage.setting::<Saved>(&format!("lrc:{}", track.key())).map_err(|e| e.to_string())?;
    Ok(saved.map(|item| match item {
        Saved::Plain(lrc) => LyricBundle { lrc, ..Default::default() },
        Saved::Bundle(bundle) => bundle,
    }).filter(|bundle| !bundle.lrc.trim().is_empty()))
}

#[tauri::command]
async fn get_lyrics(state: State<'_, AppState>, track: Track) -> CmdResult<(LyricBundle, bool)> {
    if let Some(saved) = saved_lyrics(&state.agg, &track)? { return Ok((saved, true)); }
    Ok((state.agg.get_lyrics(&track).await, false))
}

#[tauri::command]
fn bind_lyrics(state: State<'_, AppState>, key: String, lrc: String, trans_lrc: Option<String>, roma_lrc: Option<String>) -> CmdResult<()> {
    let bytes = lrc.len() + trans_lrc.as_ref().map_or(0, String::len) + roma_lrc.as_ref().map_or(0, String::len);
    if key.is_empty() || bytes > 1024 * 1024 {
        return Err("请选择歌曲和不超过 1 MB 的同步歌词".into());
    }
    let bundle = LyricBundle { lrc, trans_lrc, roma_lrc };
    state.agg.storage.save_setting(&format!("lrc:{key}"), &bundle).map_err(|e| e.to_string())
}

#[tauri::command]
fn list_local_playlists(state: State<'_, AppState>) -> CmdResult<Vec<Playlist>> {
    state
        .agg
        .storage
        .list_playlists()
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn get_local_playlist(state: State<'_, AppState>, id: String) -> CmdResult<Option<Playlist>> {
    state
        .agg
        .storage
        .get_playlist(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn create_local_playlist(
    state: State<'_, AppState>,
    name: String,
    tracks: Vec<Track>,
) -> CmdResult<String> {
    state
        .agg
        .storage
        .create_playlist(&name, None, &tracks)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn rename_playlist(state: State<'_, AppState>, id: String, name: String) -> CmdResult<()> {
    state
        .agg
        .storage
        .rename_playlist(&id, &name)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn delete_playlist(state: State<'_, AppState>, id: String) -> CmdResult<()> {
    state
        .agg
        .storage
        .delete_playlist(&id)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn add_to_playlist(state: State<'_, AppState>, id: String, tracks: Vec<Track>) -> CmdResult<usize> {
    state
        .agg
        .storage
        .add_tracks_to_playlist(&id, &tracks)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn remove_from_playlist(
    state: State<'_, AppState>,
    id: String,
    keys: Vec<String>,
) -> CmdResult<()> {
    state
        .agg
        .storage
        .remove_tracks_from_playlist(&id, &keys)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn download_track(
    state: State<'_, AppState>,
    track: Track,
    alternatives: Vec<Track>,
) -> CmdResult<()> {
    state
        .agg
         .download_track(&track, &alternatives)
         .await
         .map_err(|e| e.to_string())?;
     downloads::export(&state.agg, &track).await
}

#[tauri::command]
fn delete_download(state: State<'_, AppState>, key: String) -> CmdResult<()> {
    state
        .agg
        .audio
        .delete_download(&key)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn set_effect(state: State<'_, AppState>, preset: String) -> CmdResult<()> {
    state
        .agg
        .audio
        .set_effect(&preset)
        .map_err(|e| e.to_string())?;
    state
        .profile
        .update(|prefs| prefs.preset = preset)
        .inspect_err(|_| {
            let _ = state
                .agg
                .audio
                .set_effect(&state.profile.prefs.lock().unwrap().preset);
        })
}

#[tauri::command]
fn set_sleep_timer(state: State<'_, AppState>, seconds: Option<u32>) -> CmdResult<PlayerStatus> {
    state
        .agg
        .audio
        .set_sleep_timer(seconds)
        .map_err(|e| e.to_string())?;
    Ok(state.agg.audio.status())
}

#[tauri::command]
async fn list_offline_cache(state: State<'_, AppState>) -> CmdResult<Vec<CachedEntry>> {
    let storage = state.agg.storage.clone();
    tauri::async_runtime::spawn_blocking(move || storage.list_offline_cache())
        .await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

#[tauri::command]
async fn scan_local_dirs(state: State<'_, AppState>) -> CmdResult<usize> {
    let agg = state.agg.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let cfg = agg.storage.get_config().map_err(|e| e.to_string())?;
        agg.alist.scan_local_dirs(&cfg.local_dirs).map_err(|e| e.to_string())
    }).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn search_alist_library(state: State<'_, AppState>, query: String, offset: usize) -> CmdResult<Vec<Track>> {
    let storage = state.agg.storage.clone();
    tauri::async_runtime::spawn_blocking(move || storage.indexed_page(&query, 100, offset))
        .await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

#[tauri::command]
async fn recommendation_index(state: State<'_, AppState>) -> CmdResult<Vec<Track>> {
    let storage = state.agg.storage.clone();
    tauri::async_runtime::spawn_blocking(move || storage.recommendation_index())
        .await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

#[tauri::command]
fn get_config(state: State<'_, AppState>) -> CmdResult<AppConfig> {
    state.agg.storage.get_config().map_err(|e| e.to_string())
}

#[tauri::command]
async fn save_config(state: State<'_, AppState>, scan: State<'_, alist_scan::Scan>, section: String, config: AppConfig) -> CmdResult<()> {
    let storage = &state.agg.storage;
    match section.as_str() {
        "alist" => {
            AlistConnector::validate_service(&config).map_err(|e| e.to_string())?;
            return scan.save_config(storage, config);
        }
        "local" => storage.update_config(|saved| saved.local_dirs = config.local_dirs),
        "online_first" => storage.update_config(|saved| saved.online_first = config.online_first),
        "sources" => storage.update_config(|saved| saved.source_settings = config.source_settings),
        "prefer_mp3" => storage.update_config(|saved| saved.prefer_mp3 = config.prefer_mp3),
        "dj" => storage.update_config(|saved| {
            saved.llm_model = config.llm_model;
            saved.llm_api_key = config.llm_api_key;
            saved.llm_base_url = config.llm_base_url;
        }),
        _ => return Err("未知的设置项".into()),
    }.map_err(|e| e.to_string())
}

#[tauri::command]
async fn configure_cache(state: State<'_, AppState>, dir: String, limit: u64) -> CmdResult<()> {
    let audio = state.agg.audio.clone();
    tauri::async_runtime::spawn_blocking(move || audio.set_cache_dir(Path::new(dir.trim()), limit))
        .await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

#[tauri::command]
async fn clear_cache(state: State<'_, AppState>) -> CmdResult<usize> {
    let audio = state.agg.audio.clone();
    tauri::async_runtime::spawn_blocking(move || audio.clear_cache())
        .await
        .map_err(|e| e.to_string())?
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn alist_service(state: State<'_, AppState>, start: bool) -> CmdResult<String> {
    let cfg = get_config(state.clone())?;
    state
        .agg
        .alist
        .service_status(&cfg, start)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn place_mini(app: tauri::AppHandle, x: i32, y: i32, width: i32, height: i32) -> CmdResult<()> {
    let win = app.get_webview_window("mini").ok_or("找不到迷你播放器")?;
    if !(1..=2048).contains(&width) || !(1..=1024).contains(&height) {
        return Err("小窗尺寸无效".into());
    }
    #[cfg(windows)]
    {
        use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};
        let hwnd = win.hwnd().map_err(|e| e.to_string())?;
        // Moving and resizing separately briefly paints the full player at the tab position.
        unsafe { SetWindowPos(hwnd, None, x, y, width, height, SWP_NOACTIVATE | SWP_NOZORDER) }
            .map_err(|e| e.to_string())
    }
    #[cfg(not(windows))]
    {
        win.set_position(tauri::PhysicalPosition::new(x, y)).map_err(|e| e.to_string())?;
        win.set_size(tauri::PhysicalSize::new(width as u32, height as u32)).map_err(|e| e.to_string())
    }
}

#[tauri::command]
fn show_main(app: tauri::AppHandle, lyrics_settings: bool) -> CmdResult<()> {
    let main = app.get_webview_window("main").ok_or("找不到主窗口")?;
    main.show().map_err(|e| e.to_string())?;
    main.unminimize().map_err(|e| e.to_string())?;
    main.set_focus().map_err(|e| e.to_string())?;
    if lyrics_settings {
        main.emit("lyrics-settings", ()).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[tauri::command]
fn quit(app: tauri::AppHandle) {
    app.exit(0);
}

#[tauri::command]
fn list_logged_in_sources(state: State<'_, AppState>) -> CmdResult<Vec<String>> {
    state
        .agg
        .storage
        .list_logged_in_sources()
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn check_login(state: State<'_, AppState>, source: String) -> CmdResult<Option<bool>> {
    Ok(state.agg.scripts.check_login(&source).await)
}

const QQ_LOGIN: &str = "qq-music-login";

#[tauri::command]
async fn open_qq_login(app: tauri::AppHandle) -> CmdResult<()> {
    if let Some(window) = app.get_webview_window(QQ_LOGIN) {
        return window.set_focus().map_err(|e| e.to_string());
    }
    let url = tauri::WebviewUrl::External("https://y.qq.com/".parse().unwrap());
    tauri::WebviewWindowBuilder::new(&app, QQ_LOGIN, url)
        .title("QQ 音乐官网 · 登录后返回 Music1 保存授权")
        .inner_size(1080.0, 740.0)
        .incognito(true)
        .on_navigation(|url| url.scheme() == "https" && url.host_str().is_some_and(|h| h == "qq.com" || h.ends_with(".qq.com")))
        .on_new_window(|_, _| tauri::webview::NewWindowResponse::Deny)
        .build().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
async fn save_qq_login(app: tauri::AppHandle, state: State<'_, AppState>) -> CmdResult<()> {
    let login = app.get_webview_window(QQ_LOGIN).ok_or("请先打开 QQ 音乐官网并登录，保存前不要关闭登录窗口")?;
    let cookies = login.cookies_for_url("https://y.qq.com/".parse().unwrap())
        .map_err(|_| "无法读取 QQ 音乐登录状态，请重新打开登录窗口")?;
    let music = cookies.iter().filter(|c| matches!(c.name(),
        "qqmusic_uin" | "uin" | "wxuin" | "qqmusic_key" | "qm_keyst" | "qqmusic_key_v2" | "login_type"))
        .map(|c| format!("{}={}", c.name(), c.value())).collect::<Vec<_>>().join("; ");
    if music.is_empty() {
        return Err("还没有 QQ 音乐授权，请在官网右上角点击「登录」并完成验证".into());
    }
    state.agg.storage.save_cookie("qq", &music).map_err(|e| e.to_string())?;
    login.close().map_err(|e| e.to_string())
}

#[tauri::command]
async fn qr_login_create(state: State<'_, AppState>, source: String) -> CmdResult<QrLoginSession> {
    state
        .agg
        .scripts
        .qr_login_create(&source, None)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn qr_login_poll(
    state: State<'_, AppState>,
    source: String,
    key: String,
) -> CmdResult<QrLoginPoll> {
    state
        .agg
        .scripts
        .qr_login_poll(&source, &key)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn save_manual_cookie(state: State<'_, AppState>, source: String, cookie: String) -> CmdResult<()> {
    state
        .agg
        .storage
        .save_cookie(&source, cookie.trim())
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn logout_source(state: State<'_, AppState>, source: String) -> CmdResult<()> {
    state
        .agg
        .storage
        .delete_cookie(&source)
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn list_plugins(state: State<'_, AppState>) -> CmdResult<Vec<PluginMeta>> {
    let ids = state
        .agg
        .scripts
        .list_plugin_ids()
        .map_err(|e| e.to_string())?;
    let mut metas = Vec::new();
    for id in ids {
        if let Ok(m) = state.agg.scripts.plugin_meta(&id).await {
            metas.push(m);
        }
    }
    Ok(metas)
}

#[tauri::command]
fn read_plugin(state: State<'_, AppState>, source: String) -> CmdResult<String> {
    state
        .agg
        .scripts
        .read_plugin_code(&source)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn save_plugin(state: State<'_, AppState>, source: String, code: String) -> CmdResult<()> {
    state
        .agg
        .scripts
        .save_plugin_code(&source, &code)
        .map_err(|e| e.to_string())
}

#[tauri::command]
fn reset_plugins(state: State<'_, AppState>) -> CmdResult<()> {
    state
        .agg
        .scripts
        .reset_builtin_plugins()
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ai_scrape_alist(state: State<'_, AppState>) -> CmdResult<usize> {
    state
        .agg
        .ai_scrape_alist_library()
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ai_curate_dj(state: State<'_, AppState>, prompt: String) -> CmdResult<Playlist> {
    state
        .agg
        .ai_curate_playlist(&prompt)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
async fn ai_diagnose_plugin(
    state: State<'_, AppState>,
    source: String,
    error_message: String,
) -> CmdResult<String> {
    let cfg = state.agg.storage.get_config().map_err(|e| e.to_string())?;
    let code = state
        .agg
        .scripts
        .read_plugin_code(&source)
        .map_err(|e| e.to_string())?;
    state
        .agg
        .agent
        .diagnose_plugin_script(&cfg, &source, &code, &error_message)
        .await
        .map_err(|e| e.to_string())
}

// All WebView2 windows sharing the profile must use the same launch arguments.
fn rendering<'a>(
    builder: tauri::WebviewWindowBuilder<'a, tauri::Wry, tauri::AppHandle>,
    software: bool,
) -> tauri::WebviewWindowBuilder<'a, tauri::Wry, tauri::AppHandle> {
    if software {
        builder.additional_browser_args("--disable-gpu --disable-features=msWebOOUI,msPdfOOUI")
    } else {
        builder
    }
}

// Keep status and checkpoints independent of the next song's network requests.
async fn watch_player(app: tauri::AppHandle) {
    let state = app.state::<AppState>();
    let audio = &state.agg.audio;
    let mut revision = audio.status_revision();
    let mut saved = (revision, true);
    let mut last_save = std::time::Instant::now();
    let mut warned = false;
    loop {
        tokio::time::sleep(Duration::from_millis(500)).await;
        if let Some(message) = audio.take_playback_error() {
            let _ = app.emit_to("main", "playback-error", message);
        }
        let current = audio.status_revision();
        if current != revision {
            revision = current;
            let _ = app.emit_to("main", "player-changed", ());
        }
        let elapsed = last_save.elapsed().as_secs();
        if elapsed < 2 {
            continue;
        }
        let remember = state.profile.prefs.lock().unwrap().remember_queue();
        if saved == (revision, remember) && !(remember && elapsed >= 15 && audio.lyric_clock().1) {
            continue;
        }
        let agg = state.agg.clone();
        let result = tauri::async_runtime::spawn_blocking(move || agg.save_session(remember))
            .await.map_err(|e| e.to_string()).and_then(|r| r.map_err(|e| e.to_string()));
        last_save = std::time::Instant::now();
        match result {
            Ok(()) => {
                saved = (revision, remember);
                warned = false;
            }
            Err(e) if !warned => {
                warned = true;
                let _ = app.emit_to("main", "playback-error", format!("无法保存播放队列：{e}"));
            }
            Err(_) => {}
        }
    }
}

fn main() {
    let builder = tauri::Builder::default()
        .register_asynchronous_uri_scheme_protocol("musicart", artwork::serve);
    #[cfg(windows)]
    let builder = builder.plugin(tauri_plugin_single_instance::init(|app, _, _| {
        let _ = show_main(app.clone(), false);
    }));
    builder
        .manage(hotkeys::Hotkeys::default())
        .manage(alist_scan::Scan::default())
        .setup(|app| {
            #[cfg(windows)]
            single_instance::lock_machine(app);
            let dir = profile::profile_dir(app)?;
            let legacy = app.path().app_data_dir()?;
            let storage = Arc::new(Storage::open_profile(&dir, &legacy)?);
             music_storage::network::init(&storage);
            let profile = profile::Profile::open(dir)?;
            let mut cfg = storage.get_config()?;
            if cfg.cache_dir.is_empty() {
                cfg.cache_dir = profile::default_cache(&profile.dir)
                    .to_string_lossy()
                    .into_owned();
                if !cfg.cache_dir.is_empty() {
                    storage.save_config(&cfg)?;
                }
            }
            let scripts = ScriptHost::new(profile.dir.join("plugins"), storage.clone())?;
            let alist = AlistConnector::new(storage.clone());
            let audio = AudioEngine::new(&cfg.cache_dir, storage.clone())?;
            audio.register_cache_root(&legacy.join("offline_cache"));
            for root in storage.cache_roots()? {
                audio.register_cache_root(Path::new(&root));
            }
            let agg = Aggregator::new(storage, scripts, alist, audio, AgentCopilot::new());
            {
                let prefs = profile.prefs.lock().unwrap();
                agg.audio.set_effect(&prefs.preset)?;
                prefs.apply_audio(&agg.audio);
                agg.restore_session(prefs.remember_queue())?;
            }

            // Background queue auto-advance watcher (continues seamlessly even when window is hidden to tray)
            let bg_agg = agg.clone();
            let events = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    tokio::select! {
                        Some((id, track)) = bg_agg.audio.next_started() => {
                            bg_agg.schedule_cover(id, &track);
                            let _ = events.emit_to("main", "player-changed", ());
                            let _ = events.emit("lyric-sync", ());
                        }
                        _ = tokio::time::sleep(Duration::from_millis(250)) => {}
                    }
                    bg_agg.preload_next();
                    if let Some((index, track)) = bg_agg.audio.take_finished_auto_next() {
                        if !events.state::<AppState>().profile.prefs.lock().unwrap().auto_next() {
                            continue;
                        }
                        if let Err(message) =
                            report_playback(bg_agg.play_queued(index, &track).await)
                        {
                            let _ = events.emit_to("main", "playback-error", message);
                        }
                    }
                }
            });

            // System tray setup for Windows background music listening
            let show_item = MenuItem::with_id(app, "show", "显示主窗口", true, None::<&str>)?;
            let toggle_item = MenuItem::with_id(app, "toggle", "播放 / 暂停", true, None::<&str>)?;
            let next_item = MenuItem::with_id(app, "next", "下一首", true, None::<&str>)?;
            let quit_item = MenuItem::with_id(app, "quit", "退出 Music1", true, None::<&str>)?;
            let unlock = MenuItem::with_id(app, "unlock", "解锁桌面歌词", true, None::<&str>)?;
            let tray_menu =
                Menu::with_items(app, &[&show_item, &toggle_item, &next_item, &unlock, &quit_item])?;

            let tray_agg = agg.clone();
            let mut tray_builder = TrayIconBuilder::new()
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .on_tray_icon_event(|tray, event| {
                    if matches!(event, TrayIconEvent::Click {
                        button: MouseButton::Left, button_state: MouseButtonState::Up, ..
                    }) {
                        let _ = show_main(tray.app_handle().clone(), false);
                    }
                })
                .tooltip("Music1 · 跨平台无感聚合播放器")
                .on_menu_event(move |app_handle, event| match event.id.as_ref() {
                    "show" => {
                        let _ = show_main(app_handle.clone(), false);
                    }
                    "unlock" => {
                        if let Err(error) = profile::set_preference(
                            app_handle.state(), app_handle.clone(), "lyrics.locked".into(), 0,
                        ) {
                            let _ = show_main(app_handle.clone(), true);
                            let _ = app_handle.emit_to("main", "playback-error", error);
                        }
                    }
                    "toggle" | "next" => {
                        let agg = tray_agg.clone();
                        let handle = app_handle.clone();
                        let action = event.id.as_ref().to_string();
                        tauri::async_runtime::spawn(async move {
                            if let Err(message) = control(&handle, &agg, &action, None).await {
                                let _ = handle.emit_to("main", "playback-error", message);
                            }
                        });
                    }
                    "quit" => {
                        app_handle.exit(0);
                    }
                    _ => {}
                });
            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let _ = tray_builder.build(app);

            // The main webview requests config and playlists immediately on mount.
            system::start(app, agg.audio.clone(), &agg.storage)?;
            let software_rendering = profile.prefs.lock().unwrap().software_rendering();
            app.manage(AppState { agg, profile });
            tauri::async_runtime::spawn(watch_player(app.handle().clone()));
            for window in &app.config().app.windows {
                let builder = tauri::WebviewWindowBuilder::from_config(app.handle(), window)?;
                let win = rendering(builder, software_rendering).build()?;
                match win.label() {
                    "desktop-lyrics" => lyric_unlock::start(win, software_rendering),
                    "volume" => volume::start(win)?,
                    _ => {}
                }
            }
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == QQ_LOGIN {
                    return;
                }
                api.prevent_close();
                let app = window.app_handle();
                if window.label() == "mini" {
                    if show_main(app.clone(), false).is_ok() {
                        let _ = window.hide();
                        let _ = app.emit_to("main", "mini-closed", ());
                    }
                } else if window.label() == "desktop-lyrics" {
                    if let Err(error) = profile::set_preference(
                        app.state(), app.clone(), "lyrics.visible".into(), 0,
                    ) {
                        let _ = window.hide();
                        let _ = app.emit_to("main", "playback-error", error);
                    }
                } else if window.label() == "main"
                    && !app.get_webview_window("mini").is_some_and(|w| w.is_visible().unwrap_or(false))
                    && window
                        .state::<AppState>()
                        .profile
                        .prefs
                        .lock()
                        .unwrap()
                        .exit_on_close()
                {
                    window.app_handle().exit(0);
                } else {
                    let _ = window.hide();
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            profile::load_profile,
            profile::set_preference,
            profile::reset_lyric_style,
            lyric_unlock::watch_lyric_unlock,
            hotkeys::global_shortcuts,
            system::system_settings,
            system::set_auto_start,
            system::set_keep_awake,
            output::list_outputs,
            output::set_output,
            profile::save_history,
            profile::choose_folder,
             profile::open_folder,
             downloads::get_download_settings,
             downloads::save_download_settings,
             network::get_network_settings,
             network::save_network_settings,
             network::test_network_connection,
            configure_cache,
            clear_cache,
            alist_service,
            move_queued,
            place_mini,
            show_main,
            quit,
            search_unified,
            inspect_source,
            web_player::open_web_player,
            list_toplists,
            resolve_playlist,
            play_track,
            player_control,
            get_player_status,
            player_progress,
            lyric_clock,
            visualizer_frame,
            set_loop_range,
            artwork::search_artwork,
            artwork::import_artwork,
            artwork::choose_artwork,
            artwork::download_artwork,
            lyric_tools::search_lyric_versions,
            lyric_tools::estimate_vocal_timing,
            get_lyrics,
            bind_lyrics,
            list_local_playlists,
            get_local_playlist,
            create_local_playlist,
            rename_playlist,
            delete_playlist,
            download_track,
            delete_download,
            set_effect,
            set_sleep_timer,
            add_to_playlist,
            remove_from_playlist,
            source_options,
            queue_next,
            set_quality,
            list_offline_cache,
            alist_scan::browse_alist,
            alist_scan::alist_scan,
            scan_local_dirs,
            search_alist_library,
            recommendation_index,
            get_config,
            save_config,
            list_logged_in_sources,
            check_login,
            open_qq_login,
            save_qq_login,
            qr_login_create,
            qr_login_poll,
            save_manual_cookie,
            logout_source,
            list_plugins,
            read_plugin,
            save_plugin,
            reset_plugins,
            ai_scrape_alist,
            ai_curate_dj,
            ai_diagnose_plugin,
        ])
        .build(tauri::generate_context!())
        .expect("error while starting Music1")
        .run(|app, event| {
            if let tauri::RunEvent::Exit = event {
                app.state::<hotkeys::Hotkeys>().shutdown();
                let state = app.state::<AppState>();
                let remember = state.profile.prefs.lock().unwrap().remember_queue();
                if let Err(e) = state.agg.save_session(remember) {
                    eprintln!("无法保存播放队列：{e}");
                }
                state.agg.alist.stop_owned();
            }
        });
}
