use crate::{AppState, CmdResult};
use music_model::LyricBundle;
use serde::Serialize;
use std::time::Duration;
use tauri::State;
use tokio::time::{timeout, timeout_at, Instant};

#[derive(Serialize)]
pub(super) struct Version {
    title: String,
    artist: String,
    album: String,
    duration_sec: u32,
    lyrics: LyricBundle,
}

// One call per provider so a slow catalog can't hold back the other previews. Fetch
// lyrics by the actual search hit, not by the player's automatic cross-source match.
#[tauri::command]
pub(super) async fn search_lyric_versions(
    state: State<'_, AppState>,
    source: String,
    query: String,
) -> CmdResult<Vec<Version>> {
    if !matches!(source.as_str(), "netease" | "qq" | "kugou" | "kuwo") {
        return Err("不支持此歌词来源".into());
    }
    let q = query.trim();
    if q.is_empty() || q.chars().count() > 160 {
        return Err("请输入 1 至 160 个字符的歌名或歌手".into());
    }
    let scripts = &state.agg.scripts;
    let songs = timeout(Duration::from_secs(6), scripts.search(&source, q, 3)).await
        .map_err(|_| "搜索超时")?.map_err(|_| "无法搜索，请检查网络或音源设置")?;
    let deadline = Instant::now() + Duration::from_secs(6);
    let mut versions: Vec<Version> = Vec::new();
    let mut failed = false;
    for track in songs.into_iter().filter(|t| t.source == source).take(3) {
        let lyrics = match timeout_at(deadline, scripts.get_lyric(&source, &track)).await {
            Ok(Ok(lyrics)) => lyrics,
            Ok(Err(_)) => { failed = true; continue; }
            Err(_) => { failed = true; break; }
        };
        let bytes = lyrics.lrc.len() + lyrics.trans_lrc.as_ref().map_or(0, String::len)
            + lyrics.roma_lrc.as_ref().map_or(0, String::len);
        if lyrics.lrc.trim().is_empty() || bytes > 1024 * 1024 || versions.iter().any(|v| {
            v.lyrics.lrc == lyrics.lrc && v.lyrics.trans_lrc == lyrics.trans_lrc
                && v.lyrics.roma_lrc == lyrics.roma_lrc
        }) {
            continue;
        }
        versions.push(Version {
            title: track.title, artist: track.artist, album: track.album,
            duration_sec: track.duration_sec, lyrics,
        });
    }
    if failed && versions.is_empty() { Err("暂时无法获取歌词".into()) } else { Ok(versions) }
}

#[tauri::command]
pub(super) async fn estimate_vocal_timing(
    state: State<'_, AppState>,
    key: String,
    lines_ms: Vec<i32>,
) -> CmdResult<(i32, Vec<i32>, usize)> {
    let audio = state.agg.audio.clone();
    tokio::task::spawn_blocking(move || {
        audio.estimate_vocal_timing(&key, &lines_ms).map_err(|e| e.to_string())
    }).await.map_err(|e| e.to_string())?
}
