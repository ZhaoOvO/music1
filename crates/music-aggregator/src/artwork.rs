use super::*;
use lofty::{
    config::{ParseOptions, ParsingMode},
    file::TaggedFileExt,
    picture::PictureType,
    probe::Probe,
    tag::{ItemKey, TagType},
};
use music_audio::{check_cache_dir, plain_cache_file};
use music_storage::{Artwork, ARTWORK_PREFIX};
use sha2::{Digest, Sha256};
use std::{fs, io::{self, Read, Write}, path::{Path, PathBuf}};
use tempfile::NamedTempFile;

const LIMIT: usize = 16 * 1024 * 1024;

fn valid(bytes: &[u8]) -> bool {
    if bytes.len() > LIMIT || bytes.len() < 24 { return false; }
    match image_extension(bytes) {
        Some("jpg") => bytes.windows(2).rev().any(|s| s == [0xff, 0xd9]),
        Some("png") => &bytes[12..16] == b"IHDR" && bytes.windows(4).rev().any(|s| s == b"IEND"),
        Some("gif") => bytes.last() == Some(&0x3b),
        Some("webp") => &bytes[12..15] == b"VP8" && u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize + 8 <= bytes.len(),
        _ => false,
    }
}

// A playback request can contain a track supplied by the webview. Only known image
// hosts may initiate a native background download, including on every redirect.
fn artwork_host(url: &reqwest::Url) -> bool {
    const HOSTS: &[&str] = &[
        "mzstatic.com", "gtimg.cn", "music.126.net", "kuwo.cn", "kugou.com", "migu.cn", "hdslb.com",
        "byteimg.com", "douyinpic.com", "qishui.com", "joox.com", "dzcdn.net", "jamendo.com", "saavncdn.com",
        "gzlzfm.com", "lrts.me", "mtg.now.com", "dmhmusic.com", "qtfm.cn", "qobuz.com", "sndcdn.com",
        "scdn.co", "streetvoice.com", "suno.ai", "tidal.com", "xmcdn.com", "ytimg.com", "archive.org",
        "monophonic.digital", "audius-nodes.com", "open-audio-validator.com", "theblueprint.xyz", "figment.io",
        "staked.cloud", "stuffisup.com",
    ];
    url.scheme() == "https" && url.username().is_empty() && url.password().is_none() && url.port().is_none()
        && url.domain().is_some_and(|host| HOSTS.iter().any(|suffix| {
            host == *suffix || host.strip_suffix(suffix).is_some_and(|prefix| prefix.ends_with('.'))
        }))
}

fn embedded(path: &Path) -> Option<Vec<u8>> {
    let options = ParseOptions::new().read_properties(false).parsing_mode(ParsingMode::Relaxed);
    let mut file = Probe::open(path).ok()?.guess_file_type().ok()?.options(options).read().ok()?;
    // APEv2 binary items are not exposed by Lofty through Tag::pictures().
    let mut best = None;
    let mut rank = (false, 0);
    for tag in file.tags() {
        for (i, picture) in tag.pictures().iter().enumerate() {
            let score = (picture.pic_type() == PictureType::CoverFront, picture.data().len());
            if score > rank && valid(picture.data()) {
                best = Some((tag.tag_type(), i));
                rank = score;
            }
        }
    }
    if let Some(tag) = file.tag(TagType::Ape) {
        let mut ape = None;
        for item in tag.items() {
            let ItemKey::Unknown(name) = item.key() else { continue };
            if !name.get(..10).is_some_and(|s| s.eq_ignore_ascii_case("Cover Art ")) { continue; }
            let Some(raw) = item.value().binary() else { continue };
            // APE stores the original filename, a NUL, then the picture bytes.
            let Some(end) = raw.iter().position(|&b| b == 0) else { continue };
            let bytes = &raw[end + 1..];
            let score = (name.eq_ignore_ascii_case("Cover Art (Front)"), bytes.len());
            if score > rank && valid(bytes) {
                rank = score;
                ape = Some(bytes);
            }
        }
        if let Some(bytes) = ape { return Some(bytes.to_vec()); }
    }
    let (kind, index) = best?;
    Some(file.tag_mut(kind)?.remove_picture(index).into_data())
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn image_path(root: &Path, name: &str) -> PathBuf {
    root.join("artwork").join(name)
}

fn matches_image(path: &Path, name: &str) -> bool {
    let Ok(file) = fs::File::open(path) else { return false };
    let mut hash = Sha256::new();
    io::copy(&mut file.take(LIMIT as u64 + 1), &mut hash).is_ok_and(|count| count <= LIMIT as u64)
        && name == format!("{:x}", hash.finalize())
}

fn write_image(root: &Path, name: &str, bytes: &[u8]) -> io::Result<()> {
    let path = image_path(root, name);
    let dir = path.parent().unwrap();
    check_cache_dir(dir, true)?;
    if path.try_exists()? {
        if plain_cache_file(&path) && matches_image(&path, name) {
            return Ok(());
        }
        return Err(io::Error::other("缓存文件冲突，请检查封面目录"));
    }
    let mut file = NamedTempFile::new_in(dir)?;
    file.write_all(bytes)?;
    file.persist_noclobber(&path)?;
    Ok(())
}

fn remote(track: &Track) -> Option<&str> {
    track.cover_url.as_deref().filter(|url| !url.trim().is_empty() && !url.starts_with(ARTWORK_PREFIX))
}

impl Aggregator {
    fn artwork_file(&self, url: &str) -> Option<PathBuf> {
        let name = url.strip_prefix(ARTWORK_PREFIX)?;
        if name.len() != 64 || !name.bytes().all(|b| b.is_ascii_hexdigit()) { return None; }
        let root = self.storage.get_config().ok()?.cache_dir;
        let path = image_path(Path::new(&root), name);
        if plain_cache_file(&path) { return Some(path); }
        self.storage.cache_roots().ok()?.iter().filter(|r| *r != &root)
            .map(|r| image_path(Path::new(r), name)).find(|p| plain_cache_file(p))
    }

    pub fn cached_artwork(&self, url: &str) -> Option<Vec<u8>> {
        if let Some((_, bytes)) = self.artwork_lock.lock().unwrap().as_ref().filter(|(u, _)| u == url) {
            return Some(bytes.clone());
        }
        if !self.storage.uses_artwork(url).ok()? { return None; }
        let mut bytes = Vec::new();
        fs::File::open(self.artwork_file(url)?).ok()?.take(LIMIT as u64 + 1).read_to_end(&mut bytes).ok()?;
        (valid(&bytes) && url.strip_prefix(ARTWORK_PREFIX)? == digest(&bytes)).then_some(bytes)
    }

    fn local_artwork(&self, track: &Track) -> Option<Vec<u8>> {
        let bound = self.storage.get_binding(&track.key()).ok().flatten();
        for song in [track].into_iter().chain(bound.as_ref()).filter(|s| s.source == "local") {
            if self.storage.is_local_indexed(&song.id).unwrap_or(false) {
                if let Some(bytes) = embedded(Path::new(&song.id)) { return Some(bytes); }
            }
        }
        for song in [track].into_iter().chain(bound.as_ref()).filter(|s| s.source != "local") {
            if let Ok(Some(entry)) = self.storage.get_offline_cache(&song.key()) {
                if self.audio.owned_audio_file(&entry) {
                    if let Some(bytes) = embedded(Path::new(&entry.file_path)) { return Some(bytes); }
                }
            }
        }
        None
    }

    pub async fn fetch_cover(&self, url: &str, timeout: Duration) -> Option<Vec<u8>> {
        let mut url = reqwest::Url::parse(url).ok()?;
        if url.scheme() == "http" { url.set_scheme("https").ok()?; }
        if !artwork_host(&url) { return None; }
        let client = music_storage::network::client().redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 5 && artwork_host(attempt.url()) { attempt.follow() } else { attempt.stop() }
        })).build().ok()?;
        let mut response = client.get(url).timeout(timeout).send().await.ok()?;
        if !response.status().is_success() || response.content_length().is_some_and(|n| n > LIMIT as u64) { return None; }
        let mut bytes = Vec::with_capacity(response.content_length().unwrap_or_default() as usize);
        while let Some(chunk) = response.chunk().await.ok()? {
            if bytes.len() + chunk.len() > LIMIT { return None; }
            bytes.extend_from_slice(&chunk);
        }
        valid(&bytes).then_some(bytes)
    }

    fn forget_image(&self, old: Option<String>) {
        let Some(url) = old else { return };
        if matches!(self.storage.uses_artwork(&url), Ok(false)) {
            if let Some(path) = self.artwork_file(&url) {
                if matches_image(&path, &url[ARTWORK_PREFIX.len()..]) { let _ = fs::remove_file(path); }
            }
        }
    }

    pub fn change_artwork(&self, track: &Track, bytes: Option<&[u8]>) -> Result<Option<String>> {
        let key = track.key();
        let _lock = self.artwork_lock.lock().unwrap();
        let mut art = self.storage.artwork(&key)?;
        let old = art.manual.take();
        if let Some(bytes) = bytes {
            if !valid(bytes) {
                return Err(AggregatorError::Unavailable("请选择不超过 16 MB 的 JPG、PNG、WebP 或 GIF 图片".into()));
            }
            let name = digest(bytes);
            let root = self.storage.get_config()?.cache_dir;
            write_image(Path::new(&root), &name, bytes)
                .map_err(|e| AggregatorError::Unavailable(format!("无法保存封面，请检查缓存目录：{e}")))?;
            art.manual = Some(format!("{ARTWORK_PREFIX}{name}"));
        }
        if art.original.is_none() { art.original = remote(track).map(str::to_owned); }
        self.storage.save_artwork(&key, &art)?;
        self.forget_image(old);
        let url = art.manual.or(art.automatic).or(art.original);
        self.audio.replace_cover(&key, url.clone());
        Ok(url)
    }

    // Manual choices and automatic publications share a lock, but never hold it during a lookup.
    fn publish_cover(&self, track: &Track, id: Option<u64>, original: Option<String>, bytes: Vec<u8>) -> Option<String> {
        let key = track.key();
        let name = digest(&bytes);
        let url = format!("{ARTWORK_PREFIX}{name}");
        let mut memory = self.artwork_lock.lock().unwrap();
        if id.is_some_and(|id| !self.audio.is_current(id)) { return None; }
        let mut art = self.storage.artwork(&key).ok()?;
        if art.manual.is_some() { return None; }
        let root = self.storage.get_config().ok()?.cache_dir;
        let old = art.automatic.replace(url.clone());
        art.original = original;
        if let Some(remote) = &art.original {
            if matches!(track.source.as_str(), "local" | "alist") {
                let _ = self.storage.fill_indexed_cover(track, remote);
            }
        }
        if write_image(Path::new(&root), &name, &bytes).is_ok() && self.storage.save_artwork(&key, &art).is_ok() {
            self.forget_image(old);
            *memory = None;
        } else if art.original.is_some() {
            return art.original;
        } else {
            // A disconnected cache drive must not hide an otherwise readable embedded cover.
            *memory = Some((url.clone(), bytes));
        }
        Some(url)
    }

    async fn automatic_artwork(&self, track: &Track, art: &Artwork) -> Option<(Option<String>, Vec<u8>)> {
        let original = remote(track).or(art.original.as_deref());
        if let Some(url) = original {
            if let Some(bytes) = self.fetch_cover(url, Duration::from_secs(8)).await {
                return Some((Some(url.to_owned()), bytes));
            }
        }
        let agg = self.clone();
        let song = track.clone();
        if let Ok(Some(bytes)) = tokio::task::spawn_blocking(move || agg.local_artwork(&song)).await {
            return Some((None, bytes));
        }
        self.find_cover(track).await.map(|(url, bytes)| (Some(url), bytes))
    }

    pub async fn cover_bytes(&self, track: &Track) -> Option<Vec<u8>> {
        let art = self.storage.artwork(&track.key()).ok()?;
        if let Some(url) = &art.manual { return self.cached_artwork(url); }
        if let Some(url) = art.automatic.as_ref().or(track.cover_url.as_ref()) {
            if url.starts_with(ARTWORK_PREFIX) {
                if let Some(bytes) = self.cached_artwork(url) { return Some(bytes); }
            }
        }
        self.automatic_artwork(track, &art).await.map(|(_, bytes)| bytes)
    }

    pub async fn refresh_cover(&self, id: Option<u64>, track: &Track) {
        let key = track.key();
        let Ok(art) = self.storage.artwork(&key) else { return };
        let url = if let Some(saved) = art.manual.as_ref().or_else(|| art.automatic.as_ref().filter(|url| self.artwork_file(url).is_some())) {
            saved.clone()
        } else {
            let Some((original, bytes)) = self.automatic_artwork(track, &art).await else { return };
            let Some(url) = self.publish_cover(track, id, original, bytes) else { return };
            url
        };
        let _lock = self.artwork_lock.lock().unwrap();
        if id.is_some_and(|id| !self.audio.is_current(id)) { return; }
        let Ok(latest) = self.storage.artwork(&key) else { return };
        let chosen = if let Some(manual) = latest.manual {
            manual
        } else if art.manual.is_some() {
            // A restore completed between reading the old binding and publishing it.
            return;
        } else { url };
        if track.cover_url.as_ref() != Some(&chosen) {
            if let Some(id) = id.filter(|_| track.cover_url.is_none()) {
                self.audio.fill_cover(id, &chosen);
            } else {
                self.audio.replace_cover(&key, Some(chosen));
            }
        }
    }

    pub fn schedule_cover(&self, id: u64, track: &Track) {
        let agg = self.clone();
        let track = track.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(250)).await;
            if agg.audio.is_current(id) { agg.refresh_cover(Some(id), &track).await; }
        });
    }
}
