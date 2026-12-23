use futures_util::{future::join_all, stream, StreamExt};
use music_agent::AgentCopilot;
use music_alist::AlistConnector;
use music_audio::AudioEngine;
use music_model::{AppConfig, LyricBundle, Playlist, Priority, TopList, Track, UnifiedTrackGroup, ONLINE_SOURCES};
use music_script::ScriptHost;
use music_storage::Storage;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::time::{timeout_at, Instant};

mod artwork;
mod gapless;
mod playback;
mod probe;
pub use playback::PlayOptions;
pub use probe::Inspection;

#[derive(Debug, thiserror::Error)]
pub enum AggregatorError {
    #[error("storage error: {0}")]
    Storage(#[from] music_storage::StorageError),
    #[error("script error: {0}")]
    Script(#[from] music_script::ScriptError),
    #[error("alist error: {0}")]
    Alist(#[from] music_alist::AlistError),
    #[error("audio error: {0}")]
    Audio(#[from] music_audio::AudioError),
    #[error("agent error: {0}")]
    Agent(#[from] music_agent::AgentError),
    #[error("{0}")]
    Unavailable(String),
    #[error("已切换播放任务")]
    Superseded,
}

pub type Result<T> = std::result::Result<T, AggregatorError>;

fn catalog_only(source: &str) -> bool {
    matches!(source,
        "apple" | "spotify" | "deezer" | "qianqian" | "moov" | "streetvoice" | "bodian"
        | "jiosaavn" | "tidal" | "soundcloud" | "youtube" | "suno" | "qobuz"
        | "gdstudio" | "myfreemp3" | "gequbao" | "gequke" | "gequhai" | "fangpi" | "fivesong"
        | "heishan" | "sgogo" | "xmfwav" | "yinyuedao" | "kkws" | "leedodo" | "buguyy"
        | "htqyy" | "yinyueku" | "xiageba")
}

// Episodes and individual archive files cannot be identified by a song title.
fn standalone(source: &str) -> bool {
    matches!(source, "ximalaya" | "qingting" | "itunes" | "lrts" | "lizhi" | "opengameart" | "fma" | "wikimedia")
}

fn web_only(t: &Track) -> bool {
    matches!(t.source.as_str(), "qingting" | "lrts")
        || (t.source == "itunes" && t.extra.get("web_only").is_some_and(|v| v == "1"))
}

fn default_search(source: &str, logged: &HashSet<String>) -> bool {
    match source {
        "netease" | "qq" | "kuwo" | "kugou" | "migu" | "qishui" | "bilibili" | "apple" | "qianqian"
        | "joox" | "audius" | "ccmixter" | "deezer" | "streetvoice" | "moov" => true,
        "spotify" | "jamendo" | "tidal" | "soundcloud" => logged.contains(source),
        _ => false,
    }
}

fn priority(cfg: &AppConfig, source: &str) -> Priority {
    cfg.source_settings.get(source).map_or(Priority::Normal, |s| s.priority)
}

#[derive(Clone)]
pub struct Aggregator {
    pub storage: Arc<Storage>,
    pub scripts: ScriptHost,
    pub alist: AlistConnector,
    pub audio: AudioEngine,
    pub agent: AgentCopilot,
    queue_sources: Arc<Mutex<HashMap<String, Vec<Track>>>>,
    artwork_lock: Arc<Mutex<Option<(String, Vec<u8>)>>>,
}

impl Aggregator {
    pub fn new(
        storage: Arc<Storage>,
        scripts: ScriptHost,
        alist: AlistConnector,
        audio: AudioEngine,
        agent: AgentCopilot,
    ) -> Self {
        Self {
            storage,
            scripts,
            alist,
            audio,
            agent,
            queue_sources: Arc::default(),
            artwork_lock: Arc::default(),
        }
    }

    /// Searches local/Alist virtual index + all active JS provider plugins concurrently,
    /// returning deduplicated UnifiedTrackGroups ranked by user entitlement tier.
    pub async fn search_unified(
        &self,
        query: &str,
        sources_filter: Option<Vec<String>>,
    ) -> Result<Vec<UnifiedTrackGroup>> {
        let q = query.trim();
        if q.is_empty() {
            return Ok(Vec::new());
        }

        let logged_in: HashSet<String> = self
            .storage
            .list_logged_in_sources()
            .unwrap_or_default()
            .into_iter()
            .collect();

        let filter = sources_filter.as_deref().unwrap_or_default();
        let includes = |s: &str| filter.is_empty() || filter.iter().any(|id| id == s);
        let mut all_tracks = Vec::new();
        if includes("local") || includes("alist") {
            all_tracks.extend(
                self.storage
                    .search_indexed_tracks(q, 30)?
                    .into_iter()
                    .filter(|t| includes(&t.source)),
            );
        }

        let cfg = self.storage.get_config()?;
        let online = ONLINE_SOURCES.iter().copied().filter(|s| {
            // Don't broadcast queries to third-party indexes, metered APIs or plain HTTP.
            if filter.is_empty() { default_search(s, &logged_in) } else { includes(s) }
        });
        let results = join_all(online.map(|src| async move {
            let result = tokio::time::timeout(Duration::from_secs(10), self.scripts.search(src, q, 20)).await;
            (src, result)
        })).await;
        let mut lists = Vec::new();
        let mut errors = Vec::new();
        for (src, result) in results {
            use music_script::ScriptError;
            let reason = match result {
                Ok(Ok(hits)) => {
                    if !hits.is_empty() {
                        lists.push(hits.into_iter());
                    }
                    continue;
                }
                Err(_) => "连接超时".into(),
                Ok(Err(ScriptError::Http(0))) => "连接失败".into(),
                Ok(Err(ScriptError::Verification | ScriptError::Http(401 | 403))) if src == "spotify" => {
                    "请在「设置 → 平台授权」填写有效的 Spotify Web API 访问令牌".into()
                }
                Ok(Err(ScriptError::Verification | ScriptError::Http(401 | 403))) if matches!(src, "tidal" | "soundcloud") => {
                    "请在「设置 → 平台授权」填写有效的 API 访问令牌".into()
                }
                Ok(Err(ScriptError::Verification | ScriptError::Http(400 | 401 | 403))) if src == "youtube" => {
                    "请检查 YouTube Data API 密钥和配额，也可直接粘贴公开视频链接".into()
                }
                Ok(Err(ScriptError::Provider(485) | ScriptError::Http(401 | 403))) if src == "lrts" => {
                    "请在「设置 → 平台授权」保存懒人听书 Cookie，或粘贴公开书籍链接".into()
                }
                Ok(Err(ScriptError::Verification | ScriptError::Http(401 | 403))) if src == "jamendo" => {
                    "关键词搜索需在「设置 → 平台授权」填写 client_id，也可直接粘贴 Jamendo 单曲链接".into()
                }
                Ok(Err(ScriptError::Http(412) | ScriptError::Provider(-412))) if src == "bilibili" => {
                    "平台拒绝了搜索请求（412），请稍后重试或检查平台授权".into()
                }
                Ok(Err(ScriptError::User(message))) => message,
                Ok(Err(ScriptError::Provider(code))) => format!("平台返回错误 {code}"),
                Ok(Err(e @ (ScriptError::Http(_) | ScriptError::Verification))) => e.to_string(),
                Ok(Err(_)) => "搜索接口返回异常，请检查音源脚本".into(),
            };
            errors.push(format!("{}：{reason}", playback::source_name(src)));
        }
        if lists.is_empty() && all_tracks.is_empty() && !errors.is_empty() {
            return Err(AggregatorError::Unavailable(errors.join("；")));
        }
        while lists.iter().any(|list| !list.as_slice().is_empty()) {
            all_tracks.extend(lists.iter_mut().filter_map(Iterator::next));
        }

        self.storage.apply_artwork(&mut all_tracks)?;
        let mut groups = group_tracks(all_tracks, &logged_in, &cfg);
        rank_search_results(&mut groups, q, &cfg);
        Ok(groups)
    }

    /// Parses any supported platform playlist/album URL or chart ID (`apple`, `netease`, `qq`, `bilibili`, `qishui`).
    pub async fn resolve_playlist(
        &self,
        source: &str,
        id_or_url: &str,
    ) -> Result<Playlist> {
        let input = id_or_url.trim();
        if !matches!(source, "apple" | "netease" | "qq" | "bilibili" | "qishui") {
            return Err(AggregatorError::Unavailable("无法识别歌单或专辑链接".into()));
        }
        match self.scripts.get_playlist_detail(source, input).await {
            Err(music_script::ScriptError::User(message)) => Err(AggregatorError::Unavailable(message)),
            result => {
                let mut playlist = result?;
                self.storage.apply_artwork(&mut playlist.tracks)?;
                Ok(playlist)
            }
        }
    }

    pub async fn list_all_toplists(&self) -> Result<Vec<TopList>> {
        let sources = ["apple", "netease", "qq", "qishui"];
        let futs = sources.iter().map(|s| {
            let scripts = self.scripts.clone();
            let src = (*s).to_string();
            async move { scripts.get_toplists(&src).await.unwrap_or_default() }
        });
        let lists = join_all(futs).await;
        Ok(lists.into_iter().flatten().collect())
    }

    async fn find_cover(&self, track: &Track) -> Option<(String, Vec<u8>)> {
        if standalone(&track.source) || track.title.trim().is_empty() {
            return None;
        }
        let artist = primary_artist(&track.artist);
        let known = !artist.is_empty() && artist != "未知歌手";
        let query = if known { format!("{} {artist}", track.title) } else { track.title.clone() };
        let title = (!known).then(|| normalize_core_title(&track.title));
        // Apple can fall back from its regional catalog to web search before trying the US store.
        let deadline = Instant::now() + Duration::from_secs(12);
        for (source, budget) in [("apple", 8), ("qq", 4)] {
            let request = self.scripts.search(source, &query, 8);
            let limit = deadline.min(Instant::now() + Duration::from_secs(budget));
            let Ok(Ok(mut hits)) = timeout_at(limit, request).await else { continue };
            hits.retain(|hit| {
                let Some(url) = hit.cover_url.as_deref().and_then(|s| reqwest::Url::parse(s).ok()) else { return false };
                if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
                    return false;
                }
                // A title alone may identify dozens of recordings by different artists.
                let Some(title) = &title else { return true };
                *title == normalize_core_title(&hit.title) && ((track.duration_sec > 0 && hit.duration_sec > 0)
                    || (!track.album.is_empty() && normalize_text(&track.album) == normalize_text(&hit.album)))
            });
            let Some(hit) = metadata_match(track, &hits, source, known) else { continue };
            let url = hit.cover_url.as_ref()?;
            if let Ok(Some(bytes)) = timeout_at(deadline, self.fetch_cover(url, Duration::from_secs(4))).await {
                return Some((url.clone(), bytes));
            }
        }
        None
    }

    pub async fn get_lyrics(&self, track: &Track) -> LyricBundle {
        if standalone(&track.source) {
            return LyricBundle::default();
        }
        let key = track.key();
        let bound = self.storage.get_binding(&key).ok().flatten()
            .filter(|t| t.source != track.source || t.id != track.id);
        if let Some(lyrics) = self.lookup_lyrics(track, bound.as_ref()).await {
            let _ = self.storage.save_cached_lyrics(&key, &lyrics);
            return lyrics;
        }
        for t in bound.iter().chain([track]).filter(|t| t.source == "local") {
            if let Some(path) = t.extra.get("path") {
                if self.storage.is_local_indexed(path).unwrap_or(false) {
                    let file = std::path::Path::new(path).with_extension("lrc");
                    if let Ok(lrc) = std::fs::read_to_string(file) {
                        if has_synced_line(&lrc) {
                            return LyricBundle { lrc, ..Default::default() };
                        }
                    }
                }
            }
        }
        self.storage.cached_lyrics(&key).ok().flatten().unwrap_or_default()
    }

    async fn lookup_lyrics(&self, track: &Track, bound: Option<&Track>) -> Option<LyricBundle> {
        // Bound the offline wait without losing a line-timed result to a slow word-timing upgrade.
        let deadline = Instant::now() + Duration::from_secs(4);
        let direct = bound.into_iter().chain([track]).map(|t| (t.source.as_str(), Some(t)));
        let searches = ["netease", "qishui", "qq", "kuwo"].into_iter().map(|src| (src, None));
        let mut fallback = None;
        for (src, candidate) in direct.chain(searches) {
            let upgrading = fallback.is_some();
            if matches!(src, "local" | "alist") || (catalog_only(src) && !matches!(src, "qianqian" | "gdstudio")) {
                continue;
            }
            if candidate.is_none() && (src == track.source || bound.is_some_and(|t| t.source == src)) {
                continue;
            }
            if upgrading && !matches!(src, "netease" | "qishui" | "kugou" | "migu" | "fivesing") {
                continue;
            }
            let request = async {
                if let Some(t) = candidate {
                    self.scripts.get_lyric(src, t).await.ok()
                } else {
                    self.search_lyrics(track, src, upgrading).await
                }
            };
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let limit = deadline.min(now + Duration::from_secs(2));
            if let Ok(Some(lyrics)) = timeout_at(limit, request).await {
                if !has_synced_line(&lyrics.lrc) {
                    continue;
                }
                if word_synced(&lyrics.lrc) {
                    return Some(inherit_translations(lyrics, fallback));
                }
                fallback.get_or_insert(lyrics);
            }
        }
        fallback
    }

    async fn search_lyrics(&self, track: &Track, src: &str, upgrading: bool) -> Option<LyricBundle> {
        let artist = primary_artist(&track.artist);
        if upgrading && (artist.is_empty() || artist == "未知歌手") {
            return None;
        }
        // Reuse a matched ID from playback. Qishui search can fan out to several share pages.
        let queued = self.queue_sources.lock().unwrap().get(&track.key())
            .and_then(|hits| metadata_match(track, hits, src, true)).cloned();
        if let Some(candidate) = queued {
            return self.scripts.get_lyric(src, &candidate).await.ok();
        }
        if src == "qishui" {
            return None;
        }
        let q = if artist.is_empty() || artist == "未知歌手" {
            track.title.clone()
        } else {
            format!("{} {artist}", track.title)
        };
        let hits = self.scripts.search(src, &q, 5).await.ok()?;
        let best = metadata_match(track, &hits, src, upgrading)?;
        self.scripts.get_lyric(src, best).await.ok()
    }

    /// Runs zero-download AI filename scraping on unscraped Alist tracks and enriches cover art.
    pub async fn ai_scrape_alist_library(&self) -> Result<usize> {
        let cfg = self.storage.get_config()?;
        let tracks = self.storage.unscraped_alist()?;
        if tracks.is_empty() {
            return Ok(0);
        }
        let paths: Vec<_> = tracks.iter().map(|t| t.id.clone()).collect();
        let cleaned = self.agent.scrape_alist_filenames(&cfg, &paths).await?;
        let mut pending: HashMap<_, _> = paths.into_iter().zip(tracks).collect();
        let songs = cleaned.into_iter().filter_map(|item| {
            if item.title.trim().is_empty() {
                return None;
            }
            let mut track = pending.remove(&item.path)?;
            track.title = item.title;
            track.artist = item.artist;
            if !item.album.is_empty() {
                track.album = item.album;
            }
            Some(track)
        });
        let updated: Vec<_> = stream::iter(songs).map(|mut track| async move {
            if track.cover_url.as_deref().is_none_or(|url| url.trim().is_empty()) {
                track.cover_url = self.find_cover(&track).await.map(|(url, _)| url);
            }
            track
        }).buffer_unordered(3).collect().await;
        if updated.is_empty() {
            return Err(AggregatorError::Unavailable("AI 未返回与本批网盘路径匹配的歌曲信息".into()));
        }
        Ok(self.storage.update_scraped_alist(&cfg, &updated)?)
    }

    /// Natural-language DJ: mixes user's Alist/local tracks with online catalog into a playable playlist.
    pub async fn ai_curate_playlist(&self, prompt: &str) -> Result<Playlist> {
        let cfg = self.storage.get_config()?;
        let sample = self.storage.search_indexed_tracks("", 60)?;
        let rec = self.agent.curate_playlist(&cfg, prompt, &sample).await?;

        let logged: HashSet<_> = self.storage.list_logged_in_sources()?.into_iter().collect();
        let mut sources: Vec<_> = ONLINE_SOURCES.iter().copied().filter(|s| {
            default_search(s, &logged) && !catalog_only(s) && *s != "bilibili"
                && (*s != "joox" || logged.contains(*s))
        }).collect();
        sources.sort_by_key(|s| (priority(&cfg, s), !logged.contains(*s)));
        let mut suggested = HashSet::new();
        let queries = rec.suggestions.into_iter().filter(|s| {
            !s.title.trim().is_empty() && suggested.insert((normalize_text(&s.title), normalize_text(&s.artist)))
        }).take(15);
        let matches = stream::iter(queries)
            .map(|item| self.dj_match(item, &sources, &logged))
            .buffered(3);
        futures_util::pin_mut!(matches);
        let mut seen = HashSet::new();
        let mut resolved_tracks = Vec::new();
        while let Some(result) = matches.next().await {
            if let Some(track) = result? {
                if seen.insert(track.key()) {
                    resolved_tracks.push(track);
                }
            }
        }
        if resolved_tracks.is_empty() {
            return Err(AggregatorError::Unavailable("没有匹配到推荐歌曲，未创建歌单。请更换描述或检查音源。".into()));
        }
        let pl_id = self.storage.create_playlist(
            &rec.playlist_name,
            Some(&rec.summary),
            &resolved_tracks,
        )?;

        Ok(Playlist {
            id: pl_id,
            source: "local_playlist".to_string(),
            name: rec.playlist_name,
            description: Some(rec.summary),
            cover_url: resolved_tracks.iter().find_map(|t| t.cover_url.clone()),
            creator: Some("AI DJ".to_string()),
            track_count: resolved_tracks.len(),
            tracks: resolved_tracks,
        })
    }

    async fn dj_match(&self, item: music_agent::DjSongQuery, sources: &[&str], logged: &HashSet<String>) -> Result<Option<Track>> {
        let target = Track { title: item.title, artist: item.artist, ..Default::default() };
        let best = |hits: Vec<Track>| hits.into_iter().filter_map(|track| {
            let score = score_candidate(&target, &track, logged);
            (score >= 52).then_some((score, track))
        }).max_by_key(|(score, _)| *score).map(|(_, t)| t);
        let q = format!("{} {}", target.title.trim(), target.artist.trim());
        if let Some(local) = best(self.storage.search_indexed_tracks(q.trim(), 30)?) {
            return Ok(Some(local));
        }
        for source in sources.iter().take(2) {
            let search = self.scripts.search(source, q.trim(), 8);
            if let Ok(Ok(hits)) = tokio::time::timeout(Duration::from_secs(3), search).await {
                if let Some(song) = best(hits) {
                    return Ok(Some(song));
                }
            }
        }
        Ok(None)
    }
}

pub fn image_extension(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0xff, 0xd8, 0xff, ..] => Some("jpg"),
        b if b.starts_with(b"\x89PNG\r\n\x1a\n") => Some("png"),
        b if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") => Some("webp"),
        b if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") => Some("gif"),
        _ => None,
    }
}

fn metadata_match<'a>(track: &Track, hits: &'a [Track], src: &str, exact: bool) -> Option<&'a Track> {
    // A fuzzy catalog hit can fill a gap but must not displace known lyrics.
    let identity = exact.then(|| (normalize_core_title(&track.title), normalize_text(primary_artist(&track.artist))));
    let logged = HashSet::new();
    hits.iter().rev().filter(|c| c.source == src).filter_map(|c| {
        if let Some((title, artist)) = &identity {
            if artist.is_empty() || artist == "未知歌手" || *title != normalize_core_title(&c.title)
                || *artist != normalize_text(primary_artist(&c.artist)) {
                return None;
            }
        }
        let score = score_candidate(track, c, &logged);
        (score >= 55).then_some((score, c))
    }).max_by_key(|(score, _)| *score).map(|(_, c)| c)
}

// Plain text and metadata-only responses cannot replace a usable synchronized lyric.
fn has_synced_line(lrc: &str) -> bool {
    lrc.lines().any(|row| {
        let Some((stamp, text)) = row.trim_start_matches(['\u{feff}', ' ', '\t']).strip_prefix('[')
            .and_then(|row| row.split_once(']')) else { return false };
        let Some((start, rest)) = stamp.split_once([':', ',']) else { return false };
        start.parse::<u32>().is_ok() && rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
            && !text.trim().is_empty()
    })
}

fn word_synced(lrc: &str) -> bool {
    lrc.lines().any(|row| {
        let Some((stamp, text)) = row.split_once(']') else { return false };
        // Inline LRC and KRC use <...>; plain YRC and QRC use (...).
        let (open, close) = if stamp.contains(',') && !text.starts_with('<') { ('(', ')') } else { ('<', '>') };
        text.split(open).skip(1).any(|part| {
            let Some((tag, _)) = part.split_once(close) else { return false };
            let Some((start, rest)) = tag.split_once([':', ',']) else { return false };
            start.parse::<u32>().is_ok() && rest.as_bytes().first().is_some_and(u8::is_ascii_digit)
        })
    })
}

fn inherit_translations(mut lyrics: LyricBundle, old: Option<LyricBundle>) -> LyricBundle {
    if let Some(old) = old {
        lyrics.trans_lrc = lyrics.trans_lrc.or(old.trans_lrc);
        lyrics.roma_lrc = lyrics.roma_lrc.or(old.roma_lrc);
    }
    lyrics
}

/// Multi-dimensional track similarity scorer for seamless cross-platform source switching.
pub fn score_candidate(target: &Track, cand: &Track, logged_in: &HashSet<String>) -> i32 {
    if !compatible_version(target, cand) {
        return -100;
    }
    if let (Some(a), Some(b)) = (target.isrc.as_deref(), cand.isrc.as_deref()) {
        if !a.is_empty() && a.eq_ignore_ascii_case(b) {
            return 140;
        }
    }
    let mut score = 0i32;
    if target.duration_sec > 0 && cand.duration_sec > 0 {
        score += 25;
    }

    let t_title = normalize_core_title(&target.title);
    let c_title = normalize_core_title(&cand.title);
    if t_title.is_empty() || c_title.is_empty() {
        return -50;
    }

    let t_art = normalize_text(primary_artist(&target.artist));
    let timed = target.duration_sec > 0 && cand.duration_sec > 0;
    if cand.source == "bilibili" && target.source != "bilibili" {
        let text = normalize_text(&cand.title);
        if !timed || t_art.is_empty() || !text.contains(&t_art) || !text.contains(&format!("《{t_title}》")) {
            return -20;
        }
        score += 36;
    } else if t_title == c_title {
        score += 50;
    } else {
        // Short titles are often a prefix of an entirely different song by the same artist.
        if !timed || t_title.chars().count().min(c_title.chars().count()) < 5 {
            return -20;
        }
        let sim = strsim::jaro_winkler(&t_title, &c_title);
        if sim < 0.9 {
            return -20;
        }
        score += (sim * 40.0) as i32;
    }

    let c_art = normalize_text(primary_artist(&cand.artist));
    if !t_art.is_empty() && t_art != "未知歌手" {
        if c_art.is_empty() || c_art == "未知歌手" {
            score -= 5;
        } else if c_art == t_art || cand.artist.split(['/', '、', '&', ',', '，']).skip(1).any(|a| normalize_text(a) == t_art) {
            score += 28;
        } else if cand.source != "bilibili" {
            if !timed || strsim::jaro_winkler(&t_art, &c_art) < 0.9 {
                return -25;
            }
            score += 20;
        }
    }

    if !target.album.is_empty() && !cand.album.is_empty() && normalize_text(&target.album) == normalize_text(&cand.album) {
        score += 12;
    }
    match cand.source.as_str() {
        "local" | "alist" => score += 30,
        s if logged_in.contains(s) => score += 18,
        _ if cand.is_vip => score -= 15,
        _ => score += 5,
    }

    score
}

fn compatible_version(a: &Track, b: &Track) -> bool {
    if standalone(&a.source) || standalone(&b.source) {
        return a.source == b.source && a.id == b.id;
    }
    compatible_duration(a, b) && version_flags(a) == version_flags(b)
}

fn compatible_duration(a: &Track, b: &Track) -> bool {
    a.duration_sec == 0 || b.duration_sec == 0 || a.duration_sec.abs_diff(b.duration_sec) <= 3
}

fn group_tracks(tracks: Vec<Track>, logged_in: &HashSet<String>, cfg: &AppConfig) -> Vec<UnifiedTrackGroup> {
    let mut groups: Vec<UnifiedTrackGroup> = Vec::new();
    let mut by_song: HashMap<String, Vec<usize>> = HashMap::new();
    let mut seen = HashSet::new();
    let mut videos = Vec::new();
    for t in tracks {
        if t.title.trim().is_empty() || t.id.is_empty() || !seen.insert(t.key()) {
            continue;
        }
        if t.source == "bilibili" {
            videos.push(t);
            continue;
        }
        let song = format!(
            "{}|{}",
            normalize_core_title(&t.title),
            normalize_text(primary_artist(&t.artist))
        );
        let indices = by_song.entry(song).or_default();
        let matched = indices.iter().copied().find(|&i| {
            let g = &groups[i];
            g.primary.source != t.source
                && g.alternatives.iter().all(|a| a.source != t.source && compatible_duration(a, &t))
                && compatible_version(&g.primary, &t)
        });
        if let Some(i) = matched {
            let g = &mut groups[i];
            let alternate = if source_rank(&t, logged_in, cfg) > source_rank(&g.primary, logged_in, cfg) {
                std::mem::replace(&mut g.primary, t)
            } else {
                t
            };
            if g.primary.cover_url.is_none() {
                g.primary.cover_url.clone_from(&alternate.cover_url);
            }
            g.alternatives.push(alternate);
        } else {
            indices.push(groups.len());
            groups.push(UnifiedTrackGroup {
                fingerprint: t.key(),
                primary: t,
                alternatives: Vec::new(),
            });
        }
    }
    // Video authors are uploaders. Only merge a named recording with matching timing.
    for video in videos {
        let text = normalize_text(&video.title);
        let matched = groups.iter_mut().find(|g| {
            let t = &g.primary;
            if t.source == "bilibili"
                || t.duration_sec == 0
                || video.duration_sec == 0
                || g.alternatives.iter().any(|a| a.source == "bilibili" || !compatible_duration(a, &video))
            {
                return false;
            }
            let artist = normalize_text(primary_artist(&t.artist));
            let title = normalize_core_title(&t.title);
            !artist.is_empty()
                && !title.is_empty()
                && text.contains(&artist)
                && text.contains(&format!("《{title}》"))
                && compatible_version(t, &video)
        });
        if let Some(group) = matched {
            group.alternatives.push(video);
        } else {
            groups.push(UnifiedTrackGroup {
                fingerprint: video.key(),
                primary: video,
                alternatives: Vec::new(),
            });
        }
    }
    for group in &mut groups {
        group.alternatives.sort_by_key(|t| std::cmp::Reverse(source_rank(t, logged_in, cfg)));
    }
    groups
}

fn rank_search_results(groups: &mut [UnifiedTrackGroup], query: &str, cfg: &AppConfig) {
    let query = normalize_text(query);
    groups.sort_by_cached_key(|group| {
        let track = &group.primary;
        let title = normalize_text(&track.title);
        let artist = normalize_text(primary_artist(&track.artist));
        let song = query
            .strip_prefix(&artist)
            .or_else(|| query.strip_suffix(&artist))
            .filter(|part| !part.is_empty());
        let relevance = if title == query || song == Some(title.as_str()) {
            0
        } else if song.is_some_and(|part| title.contains(part)) {
            1
        } else if title.contains(&query) || (!title.is_empty() && query.contains(&title)) {
            2
        } else if artist.contains(&query) {
            3
        } else {
            4
        };
        (
            relevance,
            catalog_only(&track.source),
            priority(cfg, &track.source),
        )
    });
}

fn source_rank(t: &Track, logged_in: &HashSet<String>, cfg: &AppConfig) -> i32 {
    let rank = match t.source.as_str() {
        "local" => return 400,
        "alist" => return 395,
        s if catalog_only(s) => return 0,
        "joox" if !logged_in.contains("joox") => return 0,
        s if logged_in.contains(s) => 80,
        "bilibili" => 55,
        _ if !t.is_vip => 65,
        _ => 35,
    };
    rank + match priority(cfg, &t.source) {
        Priority::First => 200,
        Priority::Normal => 100,
        Priority::Last => 0,
    }
}

#[derive(PartialEq, Eq, Default)]
struct VersionFlags {
    live: bool,
    surround: bool,
    inst: bool,
    remix: bool,
    cover: bool,
    acoustic: bool,
    demo: bool,
    edited: bool,
    slowed: bool,
    sped_up: bool,
}

fn version_flags(track: &Track) -> VersionFlags {
    let lower = normalize_trad_to_simp(&track.title).to_lowercase();
    // Some catalogs put the concert identifier only on the album.
    let album = normalize_trad_to_simp(&track.album).to_lowercase();
    let concert = |s: &str| s.contains("现场") || s.contains("演唱会") || s.contains("音乐会")
        || s.split(|c: char| !c.is_ascii_alphabetic()).any(|w| matches!(w, "live" | "concert"));
    let acoustic = |s: &str| s.contains("unplugged") || s.contains("不插电") || s.contains("acoustic");
    VersionFlags {
        live: concert(&lower) || concert(&album),
        surround: lower.contains("环绕") || lower.contains("surround"),
        inst: lower.contains("伴奏")
            || lower.contains("instrumental")
            || lower.contains("inst.")
            || lower.contains("karaoke")
            || lower.contains("钢琴版")
            || lower.contains("纯音乐"),
        remix: lower.contains("remix") || lower.contains("dj版") || lower.contains("混音版"),
        acoustic: acoustic(&lower) || acoustic(&album),
        demo: lower.split(|c: char| !c.is_ascii_alphabetic()).any(|w| w == "demo") || lower.contains("小样"),
        edited: lower.contains("radio edit") || lower.contains("片段") || lower.contains("剪辑版") || lower.contains("试听版"),
        slowed: lower.contains("slowed") || lower.contains("降速版") || lower.contains("慢速版"),
        sped_up: lower.contains("sped up") || lower.contains("加速版"),
        cover: lower.contains("翻唱")
            || lower
                .split(|c: char| !c.is_ascii_alphabetic())
                .any(|word| word == "cover"),
    }
}

fn primary_artist(artist: &str) -> &str {
    artist
        .split(['/', '、', '&', ',', '，'])
        .next()
        .map(str::trim)
        .unwrap_or(artist)
}

fn normalize_core_title(title: &str) -> String {
    let simp = normalize_trad_to_simp(title);
    // Strip trailing parenthetical annotations like (电影《...》主题曲) while version_flags already captured Live/Inst
    let mut base = String::with_capacity(simp.len());
    let mut depth = 0usize;
    for ch in simp.chars() {
        match ch {
            '(' | '（' | '[' | '【' => depth += 1,
            ')' | '）' | ']' | '】' => depth = depth.saturating_sub(1),
            _ if depth == 0 => base.push(ch),
            _ => {}
        }
    }
    let candidate = normalize_text(&base);
    if candidate.is_empty() {
        normalize_text(&simp)
    } else {
        candidate
    }
}

pub fn normalize_text(s: &str) -> String {
    normalize_trad_to_simp(s)
        .chars()
        .filter(|c| {
            !c.is_whitespace()
                && !matches!(
                    c,
                    '\u{200b}'
                        | '\u{feff}'
                        | '.'
                        | ','
                        | '，'
                        | '。'
                        | '!'
                        | '！'
                        | '?'
                        | '？'
                        | '\''
                        | '"'
                        | '“'
                        | '”'
                        | '’'
                        | '-'
                        | '_'
                        | ':'
                        | '：'
                )
        })
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// High-frequency Traditional -> Simplified Chinese mapping table for HK/TW Apple Music titles & artists.
fn normalize_trad_to_simp(s: &str) -> String {
    const MAP: &[(char, char)] = &[
        ('倫', '伦'),
        ('陳', '陈'),
        ('傑', '杰'),
        ('鄧', '邓'),
        ('張', '张'),
        ('學', '学'),
        ('劉', '刘'),
        ('華', '华'),
        ('愛', '爱'),
        ('戀', '恋'),
        ('風', '风'),
        ('雲', '云'),
        ('闊', '阔'),
        ('純', '纯'),
        ('現', '现'),
        ('場', '场'),
        ('會', '会'),
        ('環', '环'),
        ('繞', '绕'),
        ('鋼', '钢'),
        ('夢', '梦'),
        ('淚', '泪'),
        ('裡', '里'),
        ('裏', '里'),
        ('後', '后'),
        ('發', '发'),
        ('髪', '发'),
        ('髮', '发'),
        ('歲', '岁'),
        ('時', '时'),
        ('間', '间'),
        ('開', '开'),
        ('關', '关'),
        ('聽', '听'),
        ('說', '说'),
        ('話', '话'),
        ('語', '语'),
        ('誰', '谁'),
        ('讓', '让'),
        ('給', '给'),
        ('紅', '红'),
        ('綠', '绿'),
        ('藍', '蓝'),
        ('東', '东'),
        ('車', '车'),
        ('馬', '马'),
        ('鳥', '鸟'),
        ('魚', '鱼'),
        ('龍', '龙'),
        ('鳳', '凤'),
        ('國', '国'),
        ('門', '门'),
        ('見', '见'),
        ('觀', '观'),
        ('歡', '欢'),
        ('樂', '乐'),
        ('樣', '样'),
        ('輯', '辑'),
        ('聲', '声'),
        ('響', '响'),
        ('電', '电'),
        ('視', '视'),
        ('點', '点'),
        ('無', '无'),
        ('與', '与'),
        ('為', '为'),
        ('這', '这'),
        ('個', '个'),
        ('們', '们'),
        ('來', '来'),
        ('過', '过'),
        ('還', '还'),
        ('進', '进'),
        ('遠', '远'),
        ('邊', '边'),
        ('選', '选'),
        ('連', '连'),
        ('遲', '迟'),
        ('達', '达'),
        ('違', '违'),
        ('遺', '遗'),
        ('遙', '遥'),
        ('陽', '阳'),
        ('陰', '阴'),
        ('際', '际'),
        ('離', '离'),
        ('難', '难'),
        ('靜', '静'),
        ('頁', '页'),
        ('順', '顺'),
        ('須', '须'),
        ('頑', '顽'),
        ('頓', '顿'),
        ('頗', '颇'),
        ('領', '领'),
        ('頭', '头'),
        ('頻', '频'),
        ('顆', '颗'),
        ('題', '题'),
        ('顏', '颜'),
        ('願', '愿'),
        ('顛', '颠'),
        ('類', '类'),
        ('顧', '顾'),
        ('顯', '显'),
        ('飛', '飞'),
        ('飲', '饮'),
        ('飽', '饱'),
        ('飾', '饰'),
        ('餅', '饼'),
        ('養', '养'),
        ('餘', '余'),
        ('館', '馆'),
        ('體', '体'),
        ('鬥', '斗'),
        ('鬧', '闹'),
        ('鬱', '郁'),
        ('鮮', '鲜'),
        ('鷗', '鸥'),
        ('黃', '黄'),
        ('齊', '齐'),
        ('齒', '齿'),
        ('齡', '龄'),
        ('溫', '温'),
        ('軌', '轨'),
        ('跡', '迹'),
        ('擱', '搁'),
        ('淺', '浅'),
        ('楓', '枫'),
        ('蘭', '兰'),
        ('雙', '双'),
        ('簡', '简'),
        ('單', '单'),
        ('壞', '坏'),
        ('斷', '断'),
        ('橋', '桥'),
        ('殘', '残'),
        ('認', '认'),
        ('員', '员'),
        ('紳', '绅'),
        ('醜', '丑'),
        ('曖', '暧'),
        ('剛', '刚'),
        ('號', '号'),
        ('誇', '夸'),
        ('傳', '传'),
        ('書', '书'),
    ];
    s.chars()
        .map(|c| {
            MAP.iter()
                .find(|(tr, _)| *tr == c)
                .map(|(_, sm)| *sm)
                .unwrap_or(c)
        })
        .collect()
}
