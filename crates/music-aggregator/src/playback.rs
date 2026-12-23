use super::*;
use futures_util::{stream, StreamExt};
use probe::Probe;
use music_audio::{AudioError, QueueUpdate};
use music_model::{AppConfig, PlayerStatus, Quality};
use serde::{Deserialize, Serialize};

#[derive(Deserialize, Serialize)]
struct Session {
    status: PlayerStatus,
    alternatives: HashMap<String, Vec<Track>>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct PlayOptions {
    pub insert: bool,
    pub queue: Option<Vec<Track>>,
    pub queue_index: Option<usize>,
    pub alternatives: HashMap<String, Vec<Track>>,
    pub preferred: Option<Track>,
    pub refresh: bool,
}

pub(super) fn quality_steps(source: &str, preferred: Quality, prefer_mp3: bool) -> impl Iterator<Item = Quality> + '_ {
    use Quality::*;
    // These providers offer MP3 at the high tier. Never raise a standard-only request.
    let steps = if prefer_mp3 && matches!(source, "qq" | "netease" | "kuwo") {
        [High, HiRes, Lossless, Standard]
    } else {
        [HiRes, Lossless, High, Standard]
    };
    steps
        .into_iter()
        .filter(move |&q| {
            match source {
                "qishui" | "alist" => q == preferred,
                "bilibili" => q == preferred.min(Lossless),
                "kugou" | "audius" | "ccmixter" => q == Standard,
                s if standalone(s) => q == Standard,
                "kuwo" | "joox" | "jamendo" | "fivesing" | "migu" => q <= preferred && q != HiRes,
                _ => q <= preferred,
            }
        })
}

pub(super) fn source_name(source: &str) -> &str {
    match source {
        "apple" => "Apple Music",
        "netease" => "网易云",
        "qq" => "QQ 音乐",
        "kuwo" => "酷我",
        "qishui" => "汽水",
        "bilibili" => "B站",
        "migu" => "咪咕",
        "kugou" => "酷狗",
        "fivesing" => "5sing",
        "qianqian" => "千千音乐",
        "audius" => "Audius",
        "ccmixter" => "ccMixter",
        "jamendo" => "Jamendo",
        "joox" => "JOOX",
        "spotify" => "Spotify",
        "deezer" => "Deezer",
        "streetvoice" => "街声",
        "moov" => "MOOV 香港",
        "bodian" => "波点音乐",
        "jiosaavn" => "JioSaavn",
        "suno" => "Suno",
        "youtube" => "YouTube 音乐",
        "tidal" => "TIDAL",
        "soundcloud" => "SoundCloud",
        "qobuz" => "Qobuz",
        "fma" => "FMA",
        "opengameart" => "OpenGameArt",
        "wikimedia" => "维基共享资源",
        "itunes" => "Apple 播客",
        "ximalaya" => "喜马拉雅",
        "lizhi" => "荔枝 FM",
        "qingting" => "蜻蜓 FM",
        "lrts" => "懒人听书",
        "gdstudio" => "GD 音乐台",
        "myfreemp3" => "MyFreeMP3",
        "buguyy" => "布谷音乐",
        "xiageba" => "下歌吧",
        "htqyy" => "好听轻音乐网",
        "yinyueku" => "音乐库",
        "fangpi" => "放屁音乐",
        "gequbao" => "歌曲宝",
        "gequke" => "歌曲客",
        "gequhai" => "歌曲海",
        "fivesong" => "5Song",
        "heishan" => "黑山音乐",
        "sgogo" => "搜歌网",
        "xmfwav" => "小蜜蜂音乐",
        "kkws" => "开开无损",
        "yinyuedao" => "音乐岛",
        "leedodo" => "乐多多",
        "alist" => "网盘",
        "local" => "本地",
        _ => source,
    }
}

pub(super) fn known_sources<'a>(
    track: &'a Track,
    preferred: Option<&'a Track>,
    bound: Option<&'a Track>,
    alternatives: &'a [Track],
) -> Vec<&'a Track> {
    let mut seen = HashSet::new();
    preferred
        .into_iter()
        .chain(bound)
        .chain([track])
        .chain(alternatives)
        .filter(|t| compatible_version(track, t) && seen.insert(t.key()))
        .collect()
}

impl Aggregator {
    pub fn save_session(&self, remember: bool) -> Result<()> {
        let sources = self.queue_sources.lock().unwrap();
        let mut status = self.audio.status();
        if !remember {
            status = PlayerStatus {
                volume: status.volume,
                play_mode: status.play_mode,
                ..Default::default()
            };
        }
        let mut alternatives = HashMap::new();
        for t in &status.queue {
            let key = t.key();
            if let Some(options) = sources.get(&key) {
                alternatives.entry(key).or_insert_with(|| options.clone());
            }
        }
        self.storage.save_setting(
            "session",
            &Session {
                status,
                alternatives,
            },
        )?;
        Ok(())
    }

    pub fn restore_session(&self, remember: bool) -> Result<()> {
        if let Some(Session {
            mut status,
            alternatives,
        }) = self.storage.setting("session")?
        {
            if remember {
                self.storage.apply_artwork(&mut status.queue)?;
                *self.queue_sources.lock().unwrap() = alternatives;
            } else {
                status = PlayerStatus {
                    volume: status.volume,
                    play_mode: status.play_mode,
                    ..Default::default()
                };
            }
            self.audio.restore_session(status);
        }
        Ok(())
    }

    pub fn move_queued(&self, from: usize, to: usize) -> Result<()> {
        let _sources = self.queue_sources.lock().unwrap();
        let mut status = self.audio.status();
        let index = status.queue_index;
        if status.loading || from >= status.queue.len() || to >= status.queue.len() {
            return Err(AggregatorError::Unavailable(
                "队列已变更或正在加载，请稍后重试".into(),
            ));
        }
        let track = status.queue.remove(from);
        status.queue.insert(to, track);
        let index = if from == index {
            to
        } else {
            index - usize::from(from < index && index <= to)
                + usize::from(to <= index && index < from)
        };
        self.audio.set_queue(status.queue, index);
        Ok(())
    }

    pub async fn play_track(&self, track: &Track, mut options: PlayOptions) -> Result<Option<String>> {
        let key = track.key();
        let art = self.storage.artwork(&key)?;
        let resolved;
        let track = if art.manual.is_some() || art.automatic.is_some()
            || track.cover_url.as_deref().is_some_and(|url| url.starts_with(music_storage::ARTWORK_PREFIX)) {
            let cover_url = art.manual.or(art.automatic).or(art.original);
            if track.cover_url != cover_url {
                resolved = Track { cover_url, ..track.clone() };
                &resolved
            } else { track }
        } else { track };
        if let Some(queue) = options.queue.as_mut() { self.storage.apply_artwork(queue)?; }
        let id = self
            .audio
            .begin_play(track, options.refresh || options.preferred.is_some());
        let existing;
        let alternatives = if options.queue.is_some() || options.alternatives.contains_key(&key) {
            options
                .alternatives
                .get(&key)
                .map(Vec::as_slice)
                .unwrap_or_default()
        } else {
            existing = self
                .queue_sources
                .lock()
                .unwrap()
                .get(&key)
                .cloned()
                .unwrap_or_default();
            &existing[..]
        };
        let result = self
            .route(
                Some(id),
                track,
                options.preferred.as_ref(),
                alternatives,
                options.refresh,
            )
            .await;
        let (provider, notice) = match result {
            Ok(provider) => provider,
            Err(err) => {
                if !self.audio.finish_play(id, QueueUpdate::Keep) {
                    return Err(AggregatorError::Superseded);
                }
                return Err(err);
            }
        };
        let mut sources = self.queue_sources.lock().unwrap();
        let replace = options.queue.is_some();
        let update = match options.queue {
            Some(queue) => QueueUpdate::Replace(queue, options.queue_index.unwrap_or(0)),
            None if options.insert => QueueUpdate::Insert(track),
            None => options.queue_index.map_or(QueueUpdate::Keep, QueueUpdate::Select),
        };
        if !self.audio.finish_play(id, update) {
            return Err(AggregatorError::Superseded);
        }
        if replace {
            *sources = options.alternatives;
        } else if options.insert {
            if let Some(items) = options.alternatives.remove(&key) {
                sources.insert(key.clone(), items);
            }
        }
        drop(sources);
        if let Some(selected) = provider.filter(|_| options.preferred.is_none() || notice.is_none()) {
            // Never remember a source until the decoder actually accepts its audio.
            if selected.key() != key || self.storage.get_binding(&key).ok().flatten().is_some() {
                let _ = self.storage.save_binding(&key, &selected);
            }
        }
        self.schedule_cover(id, track);
        Ok(notice)
    }

    pub async fn download_track(&self, track: &Track, alternatives: &[Track]) -> Result<()> {
        if matches!(track.source.as_str(), "itunes" | "ximalaya" | "lizhi" | "qingting" | "lrts") {
            return Err(AggregatorError::Unavailable("该平台不支持离线下载".into()));
        }
        if track.source == "local" {
            return Err(AggregatorError::Unavailable("本地歌曲无需下载".into()));
        }
        if self
            .audio
            .pin_cached_download(track)
            .map_err(|e| AggregatorError::Unavailable(format!("读取离线缓存失败：{e}")))?
        {
            return Ok(());
        }
        self.route(None, track, None, alternatives, false).await?;
        // Missing lyrics must not turn a verified audio download into a failure.
        let _ = tokio::time::timeout(Duration::from_secs(5), self.get_lyrics(track)).await;
        Ok(())
    }

    pub async fn play_queued(&self, index: usize, track: &Track) -> Result<()> {
        self.play_track(
            track,
            PlayOptions {
                queue_index: Some(index),
                ..Default::default()
            },
        )
        .await.map(|_| ())
    }

    pub fn queue_next(&self, mut track: Track, alternatives: Vec<Track>) -> Result<()> {
        self.storage.apply_artwork(std::slice::from_mut(&mut track))?;
        let mut sources = self.queue_sources.lock().unwrap();
        let mut status = self.audio.status();
        if status.loading || status.queue.is_empty() {
            return Err(AggregatorError::Unavailable(
                "请在歌曲开始播放后添加下一首".into(),
            ));
        }
        if !alternatives.is_empty() {
            sources.insert(track.key(), alternatives);
        }
        status.queue.insert(status.queue_index + 1, track);
        self.audio.set_queue(status.queue, status.queue_index);
        Ok(())
    }

    pub fn remove_queued(&self, index: usize) -> Result<()> {
        let mut sources = self.queue_sources.lock().unwrap();
        let mut status = self.audio.status();
        if status.loading || index == status.queue_index || index >= status.queue.len() {
            return Err(AggregatorError::Unavailable(
                "无法移除正在播放或加载的歌曲".into(),
            ));
        }
        let removed = status.queue.remove(index);
        if !status
            .queue
            .iter()
            .any(|t| t.source == removed.source && t.id == removed.id)
        {
            sources.remove(&removed.key());
        }
        self.audio.set_queue(
            status.queue,
            status.queue_index - usize::from(index < status.queue_index),
        );
        Ok(())
    }

    pub async fn source_options(&self, track: &Track, mut exclude: HashSet<String>) -> Result<Vec<Track>> {
        if standalone(&track.source) {
            return Ok(if web_only(track) || exclude.contains(&track.key()) { vec![] } else { vec![track.clone()] });
        }
        let expand = !exclude.is_empty();
        let sources = self
            .queue_sources
            .lock()
            .unwrap()
            .get(&track.key())
            .cloned()
            .unwrap_or_default();
        let bound = self.storage.get_binding(&track.key())?;
        let mut list = Vec::new();
        for t in [track].into_iter().chain(bound.as_ref()).chain(&sources) {
            if !catalog_only(&t.source) && compatible_version(track, t) && exclude.insert(t.key()) {
                list.push(t.clone());
            }
        }
        if expand || list.len() < 2 {
            let cfg = self.storage.get_config()?;
            let logged = HashSet::new();
            list.extend(
                self.storage
                    .search_indexed_tracks(&track.title, 25)?
                    .into_iter()
                    .filter(|t| {
                        !exclude.contains(&t.key()) && score_candidate(track, t, &logged) >= 52
                    }),
            );
            let mut platforms = HashSet::new();
            list.extend(self.find_matches(track, &cfg, &exclude).await?.into_iter()
                .filter(|t| platforms.insert(t.source.clone())));
        }
        Ok(list)
    }

    // Without a playback generation, resolve the same streams for an independent download.
    async fn route(
        &self,
        id: Option<u64>,
        track: &Track,
        preferred: Option<&Track>,
        alternatives: &[Track],
        refresh: bool,
    ) -> Result<(Option<Track>, Option<String>)> {
        if web_only(track) {
            return Err(AggregatorError::Unavailable("请在平台官网收听该节目".into()));
        }
        let cfg = self.storage.get_config()?;
        let bound = self.storage.get_binding(&track.key())?;
        let mut known = known_sources(track, preferred, bound.as_ref(), alternatives);
        known.sort_by_key(|t| priority(&cfg, &t.source));
        let mut seen = HashSet::new();
        let mut failures = Vec::new();
        // Try a manual choice before the old cache, without sacrificing offline fallback.
        if let Some(selected) = preferred {
            if !compatible_version(track, selected) {
                return Err(AggregatorError::Unavailable("所选音源与当前歌曲版本不一致".into()));
            }
            seen.insert(selected.key());
            if self.attempt(id, track, &[selected], &cfg, &mut failures).await?.is_some() {
                return Ok((Some(selected.clone()), None));
            }
        }
        if id.is_some() && cfg.online_first && !refresh && preferred.is_none() && track.source != "local" {
            if let Some(first) = known.iter().copied().find(|t| !catalog_only(&t.source) && t.source != "local") {
                seen.insert(first.key());
                if self.attempt(id, track, &[first], &cfg, &mut failures).await?.is_some() {
                    return Ok((Some(first.clone()), None));
                }
            }
        }
        if let Some(id) = id.filter(|_| !refresh) {
            for candidate in [track].into_iter().chain(
                known
                    .iter()
                    .copied()
                    .filter(|t| t.source != track.source || t.id != track.id),
            ) {
                if candidate.source == "local" && seen.contains(&candidate.key()) {
                    continue;
                }
                match self.audio.try_play_offline(id, track, candidate) {
                    Ok(true) => {
                        return Ok(((candidate.key() != track.key()).then(|| candidate.clone()), failures.into_iter().next()))
                    }
                    Err(e @ AudioError::Device(_)) => return Err(e.into()),
                    _ => {}
                }
                if candidate.source == "local" {
                    seen.insert(candidate.key());
                    failures.push("本地文件丢失或无法解码".into());
                }
            }
        }
        known.retain(|t| seen.insert(t.key()));
        if let Some(candidate) = self.attempt(id, track, &known, &cfg, &mut failures).await? {
            return Ok((Some(candidate.clone()), failures.into_iter().next()));
        }
        self.ensure_current(id)?;
        if standalone(&track.source) {
            let reason = failures.first().map_or("未返回完整音频", String::as_str);
            return Err(AggregatorError::Unavailable(format!("《{}》{reason}，可右键打开官网查看。", track.title)));
        }
        let indexed = self.storage.search_indexed_tracks(&track.title, 25)?;
        let candidates: Vec<_> = indexed.iter().filter(|t| {
            score_candidate(track, t, &HashSet::new()) >= 52 && seen.insert(t.key())
        }).collect();
        if let Some(candidate) = self.attempt(id, track, &candidates, &cfg, &mut failures).await? {
            return Ok((Some(candidate.clone()), failures.into_iter().next()));
        }
        self.ensure_current(id)?;
        let matches = self.find_matches(track, &cfg, &seen).await?;
        let candidates: Vec<_> = matches.iter().collect();
        if let Some(candidate) = self.attempt(id, track, &candidates, &cfg, &mut failures).await? {
            return Ok((Some(candidate.clone()), failures.into_iter().next()));
        }
        let message = if failures.is_empty() {
            "未找到相同版本的完整音频。可用歌名和歌手重新搜索，或检查网络与本地曲库。".to_string()
        } else {
            format!(
                "{}。请检查网络、平台登录状态或选择其他版本。",
                failures.join("；")
            )
        };
        let action = if id.is_some() { "播放" } else { "下载" };
        Err(AggregatorError::Unavailable(format!(
            "《{}》{action}失败：{message}",
            track.title
        )))
    }

    fn ensure_current(&self, id: Option<u64>) -> Result<()> {
        if id.is_none_or(|id| self.audio.is_current(id)) {
            Ok(())
        } else {
            Err(AggregatorError::Superseded)
        }
    }

    async fn attempt<'a>(
        &self,
        id: Option<u64>,
        track: &Track,
        candidates: &[&'a Track],
        cfg: &AppConfig,
        failures: &mut Vec<String>,
    ) -> Result<Option<&'a Track>> {
        self.ensure_current(id)?;
        // Probe concurrently in priority order. Only one candidate may install a decoder or write a file.
        let playable = (0..candidates.len()).filter(|&i| !catalog_only(&candidates[i].source));
        let pending = stream::iter(playable)
            .map(|i| async move {
                let candidate = candidates[i];
                let mut probe = Probe::default();
                let result = if candidate.source == "local" {
                    Ok(None)
                } else {
                    self.prepare(candidate, cfg, id.is_none(), &mut probe).await.map(Some)
                };
                (candidate, probe, result)
            })
            .buffered(3);
        futures_util::pin_mut!(pending);
        while let Some((candidate, mut probe, mut prepared)) = pending.next().await {
            // Index-only rows often have no duration. Validate the audio against the matched recording.
            let inferred;
            let primary = if track.duration_sec == 0 && candidate.duration_sec > 0 {
                inferred = Track { duration_sec: candidate.duration_sec, ..track.clone() };
                &inferred
            } else {
                track
            };
            let reason = loop {
                self.ensure_current(id)?;
                let stream = match prepared {
                    Err(err) => break err.detail,
                    Ok(None) => {
                        let Some(id) = id else { break "本地歌曲无需下载".to_owned() };
                        match self.audio.try_play_offline(id, track, candidate) {
                            Ok(true) => return Ok(Some(candidate)),
                            Err(e @ AudioError::Device(_)) => return Err(e.into()),
                            _ => break "本地文件丢失或无法解码".to_owned(),
                        }
                    }
                    Ok(Some(stream)) => stream,
                };
                let result = match id {
                    Some(id) => self.audio.cache_and_play_stream(id, primary, &stream, cfg.max_cache_gb).await.map(|_| ()),
                    None => self.audio.download_stream(primary, &stream, cfg.max_cache_gb).await,
                };
                let reason = match result {
                    Ok(()) => return Ok(Some(candidate)),
                    Err(e @ (AudioError::Io(_) | AudioError::Storage(_))) if id.is_none() => {
                        return Err(AggregatorError::Unavailable(format!("保存下载失败，请检查磁盘空间和文件权限：{e}")))
                    }
                    Err(e @ (AudioError::Device(_) | AudioError::Io(_) | AudioError::Storage(_))) => return Err(e.into()),
                    Err(AudioError::Http(_)) => "音频下载失败",
                    Err(_) => "音频受限、截断或无法解码",
                };
                self.ensure_current(id)?;
                probe.failure = Some(Inspection::new("failed", reason));
                prepared = if let Some(backup) = probe.try_urls(self.audio.http_client(), stream).await {
                    Ok(Some(backup))
                } else {
                    self.prepare(candidate, cfg, id.is_none(), &mut probe).await.map(Some)
                };
            };
            let message = format!("{}：{reason}", source_name(&candidate.source));
            if !failures.contains(&message) { failures.push(message); }
        }
        Ok(None)
    }

    async fn find_matches(
        &self,
        track: &Track,
        cfg: &AppConfig,
        seen: &HashSet<String>,
    ) -> Result<Vec<Track>> {
        let logged: HashSet<_> = self.storage.list_logged_in_sources()?.into_iter().collect();
        let mut pool = Vec::new();
        let artist = primary_artist(&track.artist);
        let keyword = if artist.is_empty() || artist == "未知歌手" {
            track.title.clone()
        } else {
            format!("{} {artist}", track.title)
        };
        let lookups = ONLINE_SOURCES.iter().copied().filter(|s| {
            default_search(s, &logged) && !catalog_only(s) && (*s != "joox" || logged.contains(*s))
        }).map(|s| {
            tokio::time::timeout(Duration::from_secs(8), self.scripts.search(s, &keyword, 12))
        });
        for hits in join_all(lookups).await {
            if let Ok(Ok(hits)) = hits {
                pool.extend(hits);
            }
        }
        let mut unique = HashSet::new();
        pool.retain(|t| {
            let key = t.key();
            !t.id.is_empty() && !seen.contains(&key) && unique.insert(key)
        });
        let mut matches: Vec<_> = pool.iter().enumerate().filter_map(|(i, t)| {
            let score = score_candidate(track, t, &logged);
            (score >= 52).then_some((priority(cfg, &t.source), std::cmp::Reverse(score), i))
        }).collect();
        matches.sort_unstable();
        // Try one recording per platform first, then other releases in the same order.
        let mut counts = HashMap::new();
        let mut ranked = Vec::with_capacity(matches.len());
        for (_, _, i) in matches {
            let count = counts.entry(&pool[i].source).or_insert(0);
            ranked.push((*count, i));
            *count += 1;
        }
        ranked.sort_by_key(|&(round, _)| round);
        let mut result: Vec<_> = ranked.into_iter().map(|(_, i)| std::mem::take(&mut pool[i])).collect();
        if result.is_empty() && !pool.is_empty() && AgentCopilot::is_configured(cfg) {
            pool.retain(|t| compatible_version(track, t));
            if let Ok(Some(idx)) = self
                .agent
                .pick_cross_language_match(cfg, track, &pool)
                .await
            {
                result.push(pool.swap_remove(idx));
            }
        }
        Ok(result)
    }
}
