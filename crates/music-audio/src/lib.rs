use aes::cipher::{KeyIvInit, StreamCipher};
use futures_util::StreamExt;
use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType, TaggedFileExt};
use lofty::probe::Probe;
use music_model::{CachedEntry, PlayMode, PlayerStatus, Quality, StreamSource, Track};
use music_storage::Storage;
use reqwest::Client;
use rodio::{Decoder, Player, Source};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufReader, Cursor, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

mod effects;
mod output;
mod progressive;
pub use output::{OutputDevice, OutputPreference, OutputSelection};

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("network error: {0}")]
    Http(reqwest::Error),
    #[error("音频文件读写失败：{0}")]
    Io(#[from] io::Error),
    #[error("storage error: {0}")]
    Storage(#[from] music_storage::StorageError),
    #[error("{0}")]
    Rejected(String),
    #[error("audio device error: {0}")]
    Device(String),
}

impl From<reqwest::Error> for AudioError {
    fn from(error: reqwest::Error) -> Self {
        Self::Http(error.without_url())
    }
}

pub type Result<T, E = AudioError> = std::result::Result<T, E>;

#[cfg(windows)]
fn local_drive(dir: &Path) -> bool {
    use std::path::Prefix;
    #[link(name = "kernel32")]
    extern "system" {
        fn GetDriveTypeW(root: *const u16) -> u32;
    }
    let Some(Component::Prefix(prefix)) = dir.components().next() else {
        return false;
    };
    let drive = match prefix.kind() {
        Prefix::Disk(letter) | Prefix::VerbatimDisk(letter) => letter,
        _ => return false,
    };
    let root = [drive as u16, b':' as u16, b'\\' as u16, 0];
    // SAFETY: root is a NUL-terminated UTF-16 drive path. Exclude mapped network drives.
    matches!(unsafe { GetDriveTypeW(root.as_ptr()) }, 2 | 3 | 6)
}

fn is_link(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 != 0 // FILE_ATTRIBUTE_REPARSE_POINT, including junctions
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

const GIB: u64 = 1024 * 1024 * 1024;

#[cfg(windows)]
fn auto_budget(dir: &Path) -> io::Result<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows::{core::PCWSTR, Win32::Storage::FileSystem::GetDiskFreeSpaceExW};
    let path: Vec<_> = dir.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0;
    unsafe { GetDiskFreeSpaceExW(PCWSTR(path.as_ptr()), Some(&mut free), None, None) }
        .map_err(io::Error::other)?;
    Ok((free / 10).clamp(GIB, 15 * GIB))
}

#[cfg(not(windows))]
fn auto_budget(_: &Path) -> io::Result<u64> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "自动缓存上限仅支持 Windows"))
}

fn check_cache_dir(dir: &Path, create: bool) -> io::Result<()> {
    let invalid = || {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            "请选择已连接的本地磁盘上的绝对路径，不能包含上级目录",
        )
    };
    if !dir.is_absolute() || dir.to_str().is_none_or(|s| s.starts_with("//")) {
        return Err(invalid());
    }
    #[cfg(windows)]
    if !local_drive(dir) {
        return Err(invalid());
    }
    for part in dir.components() {
        if matches!(part, Component::ParentDir | Component::CurDir) {
            return Err(invalid());
        }
        #[cfg(windows)]
        if let Component::Normal(name) = part {
            let name = name.to_string_lossy();
            if name.contains([':', '/']) || name.ends_with(['.', ' ']) {
                return Err(invalid());
            }
        }
    }

    // Check each parent before creating anything below it, including when a drive returns.
    let mut path = PathBuf::with_capacity(dir.as_os_str().len());
    for part in dir.components() {
        path.push(part);
        if matches!(part, Component::Prefix(_)) {
            continue;
        }
        let meta = match path.symlink_metadata() {
            Err(e) if create && e.kind() == io::ErrorKind::NotFound => {
                fs::create_dir(&path)?;
                path.symlink_metadata()?
            }
            result => result?,
        };
        if !meta.is_dir() || is_link(&meta) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "缓存路径必须是普通文件夹，不能包含符号链接或重解析点",
            ));
        }
    }
    Ok(())
}

fn plain_cache_file(path: &Path) -> bool {
    path.parent()
        .is_some_and(|dir| check_cache_dir(dir, false).is_ok())
        && path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && !is_link(&m))
}

fn cache_error(dir: &Path, error: io::Error) -> AudioError {
    AudioError::Io(io::Error::new(
        error.kind(),
        format!(
            "缓存目录不可用（{}），请检查磁盘和写入权限或更换目录：{error}",
            dir.display()
        ),
    ))
}

const MEMORY_PLAYBACK_LIMIT: u64 = 128 * 1024 * 1024;
const MAX_VOLUME: f32 = 1.2;

// Share the encoded bytes, not decoded PCM, across the player, gain scan and device switches.
#[derive(Clone)]
struct AudioBytes(Arc<Vec<u8>>);

impl AsRef<[u8]> for AudioBytes {
    fn as_ref(&self) -> &[u8] {
        &self.0
    }
}

struct PlaybackFile {
    path: PathBuf,
    temporary: bool,
    memory: Option<AudioBytes>,
    progressive: Option<progressive::Playback>,
}

impl PlaybackFile {
    fn existing(path: PathBuf) -> Self {
        Self {
            path,
            temporary: false,
            memory: None,
            progressive: None,
        }
    }

    fn preload(&mut self, limit: u64) -> io::Result<()> {
        let file = File::open(&self.path)?;
        let meta = file.metadata()?;
        let len = meta.len();
        if !meta.is_file() || len > limit {
            return Ok(());
        }
        let mut bytes = Vec::new();
        if bytes.try_reserve_exact(len as usize).is_err() {
            return Ok(());
        }
        // Bound the read even if the file grows after the metadata check.
        file.take(len).read_to_end(&mut bytes)?;
        if bytes.len() as u64 == len {
            self.memory = Some(AudioBytes(Arc::new(bytes)));
        }
        Ok(())
    }

    fn stage(dir: &Path, hash: &str, ext: &str, id: u64) -> Result<(Self, File)> {
        if dir.as_os_str().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "请先设置缓存目录，再播放在线音乐或下载歌曲",
            )
            .into());
        }
        check_cache_dir(dir, true).map_err(|e| cache_error(dir, e))?;
        // A new name per attempt keeps the previous cache playable until SQLite commits.
        let nonce = RandomState::new().hash_one(id);
        let path = dir.join(format!("{hash}-{nonce:016x}.{ext}"));
        let file = File::create_new(&path).map_err(|e| cache_error(dir, e))?;
        Ok((
            Self {
                path,
                temporary: true,
                memory: None,
                progressive: None,
            },
            file,
        ))
    }
}

impl Drop for PlaybackFile {
    fn drop(&mut self) {
        self.progressive.take();
        if self.temporary && plain_cache_file(&self.path) {
            let _ = fs::remove_file(&self.path);
        }
    }
}

pub enum QueueUpdate<'a> {
    Keep,
    Select(usize),
    Replace(Vec<Track>, usize),
    Insert(&'a Track),
}

enum AudioRequest {
    Play(Box<PlayFile>),
    Output {
         select: Option<OutputPreference>,
        reply: mpsc::SyncSender<Result<OutputSelection>>,
    },
}

struct Prepared {
    decoder: Box<dyn Source + Send>,
    gain: f32,
    status: PlayerStatus,
}

struct PlayFile {
    id: u64,
    file: PlaybackFile,
    audio: Prepared,
    reply: mpsc::SyncSender<Result<()>>,
}

#[derive(Clone, Copy)]
enum SleepTimer {
    EndOfTrack,
    Deadline(Instant),
}

#[derive(Default)]
struct SharedState {
    generation: u64,
    active_generation: u64,
    revision: u64,
    playback_error: Option<String>,
    pending_http: Option<tokio::sync::oneshot::Sender<()>>,
    preserve_position: bool,
    raw_volume: bool,
    memory_playback: bool,
    status: PlayerStatus,
    sink: Option<Arc<Player>>,
    gain: f32,
    effects: Arc<effects::Controls>,
    file: Option<PlaybackFile>,
    finished: bool,
    sleep: Option<SleepTimer>,
}

impl SharedState {
    fn changed(&mut self) {
        self.revision = self.revision.wrapping_add(1);
    }

    fn position(&self) -> f64 {
        self.sink.as_ref().map_or(self.status.position_sec, |sink| {
            let pos = self.file.as_ref().and_then(|f| f.progressive.as_ref())
                .map_or_else(|| sink.get_pos(), |p| p.clock.position());
            clamp_position(pos.as_secs_f64(), self.status.duration_sec)
        })
    }

    fn progress(&self) -> (f64, Option<u32>) {
        let remaining = self.sleep.map(|timer| match timer {
            SleepTimer::EndOfTrack => 0,
            SleepTimer::Deadline(d) => d
                .saturating_duration_since(Instant::now())
                .as_secs_f64()
                .ceil()
                .max(1.0) as u32,
        });
        (self.position(), remaining)
    }

    fn fail_playback(&mut self, error: String) {
        let Some(sink) = &self.sink else { return };
        self.status.position_sec = self.position();
        sink.stop();
        self.sink = None;
        self.file = None;
        self.status.playing = false;
        // The next Play must resolve a fresh source, just like a restored session.
        self.status.active_source = None;
        self.status.cached_offline = false;
        self.finished = false;
        if !self.status.loading || self.active_generation == self.generation {
            self.playback_error = Some(error);
        }
        self.changed();
    }

    fn poll_playback(&mut self) {
        let Some(sink) = &self.sink else { return };
        let empty = sink.empty();
        let failure = self.file.as_ref()
            .and_then(|file| file.progressive.as_ref())
            .and_then(progressive::Playback::failure);
        if let Some(error) = failure {
            self.fail_playback(error.clone());
        } else if empty {
            self.status.playing = false;
            self.status.position_sec = self.status.duration_sec;
            self.finished = !self.status.loading;
            self.sink = None;
            if !self.status.loading {
                self.file = None;
            }
            self.changed();
        }
    }

    fn expire_sleep(&mut self, now: Instant) {
        match self.sleep {
            Some(SleepTimer::Deadline(deadline)) if now >= deadline => {
                if let Some(sink) = &self.sink {
                    sink.pause();
                }
                self.status.playing = false;
                if self.status.loading {
                    self.generation = self.generation.wrapping_add(1);
                    self.pending_http = None;
                    self.status.loading = false;
                }
            }
            Some(SleepTimer::EndOfTrack) if self.finished => {}
            _ => return,
        }
        self.finished = false;
        self.sleep = None;
        self.changed();
    }

    fn check_pending(&self, id: u64) -> Result<()> {
        if self.generation == id && self.status.loading {
            Ok(())
        } else {
            Err(AudioError::Rejected("播放请求已取消".into()))
        }
    }

    fn resume_at(&self, next: &PlayerStatus) -> Option<(Duration, bool)> {
        let current = self.status.current_track.as_ref()?;
        let target = next.current_track.as_ref()?;
        if current.source != target.source || current.id != target.id {
            return None;
        }
        if self.sink.is_none() && self.status.active_source.is_none() {
            let pos = self.status.position_sec;
            return (pos > 0.0 && (next.duration_sec == 0.0 || pos < next.duration_sec))
                .then(|| (Duration::from_secs_f64(pos), true));
        }
        if !self.preserve_position {
            return None;
        }
        self.sink.as_ref()?;
        let pos = clamp_position(self.position(), next.duration_sec);
        Some((Duration::from_secs_f64(pos), self.status.playing))
    }

    fn set_queue(&mut self, tracks: Vec<Track>, index: usize) {
        self.status.queue = tracks;
        self.status.queue_index = index.min(self.status.queue.len().saturating_sub(1));
    }

    fn target(&self, delta: isize) -> Option<(usize, Track)> {
        let len = self.status.queue.len();
        if len == 0 {
            return None;
        }
        let current = self.status.queue_index;
        let offset = if self.status.play_mode == PlayMode::Shuffle && len > 1 && delta != 0 {
            1 + RandomState::new().hash_one(current) as usize % (len - 1)
        } else {
            delta.rem_euclid(len as isize) as usize
        };
        let index = (current + offset) % len;
        Some((index, self.status.queue[index].clone()))
    }
}

struct CacheRoots {
    current: PathBuf,
    previous: HashSet<PathBuf>,
}

impl CacheRoots {
    fn owns_cache_file(&self, key: &str, path: &Path) -> bool {
        let Some(dir) = path.parent() else {
            return false;
        };
        if key.starts_with("local:") || (dir != self.current && !self.previous.contains(dir)) {
            return false;
        }
        let Some((stem, ext)) = path
            .file_name()
            .and_then(|s| s.to_str())
            .and_then(|s| s.rsplit_once('.'))
        else {
            return false;
        };
        let hash = hash_key(key);
        // Older releases used just the hash; staged files add a 16-digit nonce.
        let valid_name = stem == hash
            || stem.split_once('-').is_some_and(|(prefix, nonce)| {
                prefix == hash && nonce.len() == 16 && nonce.bytes().all(|b| b.is_ascii_hexdigit())
            });
        valid_name
            && !ext.is_empty()
            && ext.bytes().all(|b| b.is_ascii_alphanumeric())
            && plain_cache_file(path)
    }

    fn owns_entry(&self, entry: &CachedEntry) -> Result<bool> {
        let owned = entry.track.key() == entry.track_key
            && self.owns_cache_file(&entry.track_key, Path::new(&entry.file_path));
        if !owned && entry.downloaded {
            return Err(AudioError::Rejected(
                "原下载文件不可用，请连接原缓存磁盘并检查目录".into(),
            ));
        }
        Ok(owned)
    }

    fn evict(&self, storage: &Storage, playing: Option<&Path>, bytes: u64) -> Result<usize> {
        let removed = storage.enforce_cache_budget(bytes, |key, path| {
            Some(path) != playing && self.owns_cache_file(key, path)
        })?;
        Ok(removed.len())
    }
}

#[derive(Clone)]
pub struct AudioEngine {
    tx: mpsc::Sender<AudioRequest>,
    state: Arc<Mutex<SharedState>>,
    // Keep an offline file protected from lookup through decoder installation.
    cache: Arc<Mutex<CacheRoots>>,
    storage: Arc<Storage>,
    client: Client,
}

impl AudioEngine {
    pub fn new(cache_dir: impl AsRef<Path>, storage: Arc<Storage>) -> Result<Self> {
        let state = Arc::new(Mutex::new(SharedState {
            status: PlayerStatus {
                volume: 0.85,
                ..Default::default()
            },
            ..Default::default()
        }));

        let (tx, rx) = mpsc::channel();
        let thread_state = state.clone();
        let output = output::Route::new(storage.clone())?;

        std::thread::Builder::new()
            .name("music1-audio".to_string())
            .spawn(move || run_audio_thread(rx, thread_state, output))
            .map_err(|e| AudioError::Device(e.to_string()))?;

         let client = music_storage::network::client()
            .timeout(Duration::from_secs(120))
            .connect_timeout(Duration::from_secs(8))
            .build()?;

        Ok(Self {
            tx,
            state,
            // A disconnected cache drive must not prevent startup or local playback.
            cache: Arc::new(Mutex::new(CacheRoots {
                current: cache_dir.as_ref().to_path_buf(),
                previous: HashSet::new(),
            })),
            storage,
            client,
        })
    }

    pub fn http_client(&self) -> &reqwest::Client {
        &self.client
    }

    pub fn set_cache_dir(&self, dir: &Path, limit_gb: u64) -> Result<()> {
        if limit_gb > 1024 {
            return Err(AudioError::Rejected("缓存上限应为 1 至 1024 GB".into()));
        }
        let mut cache = self.cache.lock().unwrap();
        let (_probe, mut handle) = PlaybackFile::stage(dir, "music1-probe", "tmp", 0)?;
        handle.write_all(b"1").map_err(|e| cache_error(dir, e))?;
        handle.sync_all().map_err(|e| cache_error(dir, e))?;
        if limit_gb == 0 {
            auto_budget(dir)?;
        }
        self.storage.update_config(|cfg| {
            cfg.cache_dir = dir.to_string_lossy().into_owned();
            cfg.max_cache_gb = limit_gb;
        })?;
        if cache.current != dir {
            let previous = std::mem::replace(&mut cache.current, dir.to_path_buf());
            cache.previous.insert(previous);
        }
        Ok(())
    }

    /// Only pass roots from app settings/history, never the parent of a cached entry.
    pub fn register_cache_root(&self, dir: &Path) {
        self.cache
            .lock()
            .unwrap()
            .previous
            .insert(dir.to_path_buf());
    }

    pub fn clear_cache(&self) -> Result<usize> {
        let cache = self.cache.lock().unwrap();
        cache
            .evict(&self.storage, self.playing_path().as_deref(), 0)
            .map_err(|e| AudioError::Rejected(format!("清理缓存失败，请检查文件权限：{e}")))
    }

    fn playing_path(&self) -> Option<PathBuf> {
        self.state
            .lock()
            .unwrap()
            .file
            .as_ref()
            .map(|f| f.path.clone())
    }

    fn stage_cache(&self, key: &str, ext: &str, id: u64) -> Result<(PlaybackFile, File)> {
        let cache = self.cache.lock().unwrap();
        PlaybackFile::stage(&cache.current, &hash_key(key), ext, id)
    }

    pub fn begin_play(&self, preserve_position: bool) -> u64 {
        let mut st = self.state.lock().unwrap();
        st.generation = st.generation.wrapping_add(1);
        st.pending_http = None;
        st.preserve_position = preserve_position;
        st.status.loading = true;
        st.finished = false;
        st.playback_error = None;
        st.changed();
        st.generation
    }

    pub fn is_current(&self, id: u64) -> bool {
        self.state.lock().unwrap().generation == id
    }

    pub fn finish_play(&self, id: u64, update: QueueUpdate<'_>) -> bool {
        let mut st = self.state.lock().unwrap();
        if st.check_pending(id).is_err() {
            return false;
        }
        st.status.loading = false;
        st.pending_http = None;
        st.changed();
        if st.sink.is_none() {
            st.file = None;
        }
        let status = &mut st.status;
        match update {
            QueueUpdate::Keep => {}
            QueueUpdate::Select(index) => {
                status.queue_index = index.min(status.queue.len().saturating_sub(1));
            }
            QueueUpdate::Replace(tracks, index) => st.set_queue(tracks, index),
            QueueUpdate::Insert(track) => {
                status.queue_index = status.queue.iter()
                    .position(|item| item.id == track.id && item.source == track.source)
                    .unwrap_or_else(|| {
                        let next = (status.queue_index + 1).min(status.queue.len());
                        status.queue.insert(next, track.clone());
                        next
                    });
            }
        }
        true
    }

    pub fn try_play_offline(&self, id: u64, primary: &Track, provider: &Track) -> Result<bool> {
        let cache = self.cache.lock().unwrap();
        self.state.lock().unwrap().check_pending(id)?;
        if provider.source == "local" {
            let path = PathBuf::from(provider.extra.get("path").unwrap_or(&provider.id));
            if path.is_file() {
                self.play_file(
                    id,
                    PlaybackFile::existing(path),
                    primary,
                    &provider.source,
                    true,
                    None,
                )?;
                return Ok(true);
            }
        }

        let Some(entry) = self.storage.get_offline_cache(&provider.key())? else {
            return Ok(false);
        };
        if !cache.owns_entry(&entry)? {
            return Err(AudioError::Rejected(
                "不是应用管理的缓存文件，无法播放".into(),
            ));
        }
        let source = entry
            .track
            .extra
            .get("cached_source")
            .unwrap_or(&provider.source);
        self.play_file(
            id,
            PlaybackFile::existing(entry.file_path.into()),
            primary,
            source,
            true,
            None,
        )?;
        Ok(true)
    }

    pub fn delete_download(&self, key: &str) -> Result<()> {
        let cache = self.cache.lock().unwrap();
        let entry = self
            .storage
            .get_offline_cache(key)
            .map_err(|e| AudioError::Rejected(format!("读取缓存失败：{e}")))?
            .ok_or_else(|| AudioError::Rejected("缓存文件不存在或已删除".into()))?;
        let path = Path::new(&entry.file_path);
        if !cache.owns_entry(&entry)? {
            return Err(AudioError::Rejected(
                "不是应用管理的缓存文件，无法删除".into(),
            ));
        }
        if self
            .state
            .lock()
            .unwrap()
            .file
            .as_ref()
            .is_some_and(|f| f.path == path)
        {
            return Err(AudioError::Rejected(
                "该文件正在使用，请停止播放后再删除".into(),
            ));
        }
        match self.storage.remove_offline_cache(key, &entry.file_path) {
            Ok(true) => Ok(()),
            Ok(false) => Err(AudioError::Rejected("缓存已更新，请刷新后重试".into())),
            Err(e) => Err(AudioError::Rejected(format!(
                "删除缓存失败，请检查文件权限：{e}"
            ))),
        }
    }

    pub fn pin_cached_download(&self, track: &Track) -> Result<bool> {
        let cache = self.cache.lock().unwrap();
        let key = track.key();
        let Some(entry) = self.storage.get_offline_cache(&key)? else {
            return Ok(false);
        };
        let path = Path::new(&entry.file_path);
        if !cache.owns_entry(&entry)?
            || path.metadata()?.len() != entry.size_bytes
            || verify_download(path, track).is_err()
        {
            return Ok(false);
        }
        Ok(entry.downloaded || self.storage.pin_download(&key, &entry.file_path)?)
    }

    async fn stage_stream(
        &self,
        play_id: Option<u64>,
        primary: &Track,
        stream: &StreamSource,
    ) -> Result<(PlaybackFile, CachedEntry, Option<progressive::Transfer>)> {
        let check_pending = || match play_id {
            Some(id) => self.state.lock().unwrap().check_pending(id),
            None => Ok(()),
        };
        check_pending()?;
        let key = primary.key();
        let ext = sanitize_ext(&stream.ext);
        let (staged, handle) = self.stage_cache(&key, &ext, play_id.unwrap_or_default())?;
        let (resp, ranged) = progressive::request(&self.client, stream, play_id.is_some()).await?;
        check_pending()?;
        let (written, transfer) = if let Some(len) = ranged {
            let transfer = progressive::Transfer::start(
                self.client.clone(), stream.clone(), resp, handle, len,
            );
            (len, Some(transfer))
        } else {
            let expected_len = progressive::full_length(&resp)?;
            let mut file = tokio::fs::File::from_std(handle);
            let write_error = |e| cache_error(staged.path.parent().unwrap(), e);
            let mut stream_bytes = resp.bytes_stream();
            let mut written = 0;
            let mut aes_ctr = stream.aes_key_hex.as_deref().and_then(init_aes128_ctr);
            while let Some(chunk) = stream_bytes.next().await {
                check_pending()?;
                let chunk = chunk?;
                written += chunk.len() as u64;
                progressive::check_size(written)?;
                if let Some(cipher) = &mut aes_ctr {
                    let mut data = chunk.to_vec();
                    cipher.apply_keystream(&mut data);
                    file.write_all(&data).await.map_err(write_error)?;
                } else {
                    file.write_all(&chunk).await.map_err(write_error)?;
                }
            }
            file.flush().await.map_err(write_error)?;
            if written < 32 * 1024 {
                return Err(AudioError::Rejected(
                    "音频数据小于 32KB，疑似无效流或风控拦截".into(),
                ));
            }
            if expected_len.is_some_and(|len| len != written) {
                return Err(AudioError::Rejected("音频流未完整下载".into()));
            }
            (written, None)
        };

        let mut track = primary.clone();
        track
            .extra
            .insert("cached_source".into(), stream.resolved_from.clone());
        let entry = CachedEntry {
            track_key: key,
            track,
            file_path: staged.path.to_string_lossy().into_owned(),
            ext,
            size_bytes: written,
            lrc: None,
            trans_lrc: None,
            pinned: play_id.is_none(),
            downloaded: play_id.is_none(),
        };
        Ok((staged, entry, transfer))
    }

    pub async fn download_stream(
        &self,
        primary: &Track,
        stream: &StreamSource,
        max_cache_gb: u64,
    ) -> Result<()> {
        if !stream.cacheable {
            return Err(AudioError::Rejected("该音源仅支持在线播放".into()));
        }
        let (staged, entry, _) = self.stage_stream(None, primary, stream).await?;
        self.commit_download(staged, &entry, max_cache_gb)
    }

    fn commit_download(
        &self,
        mut staged: PlaybackFile,
        entry: &CachedEntry,
        max_cache_gb: u64,
    ) -> Result<()> {
        verify_download(&staged.path, &entry.track)?;
        let cache = self.cache.lock().unwrap();
        let playing = self.playing_path();
        // Playback may have filled this cache slot while the download was in flight.
        if let Some(path) = playing
            .as_deref()
            .filter(|p| cache.owns_cache_file(&entry.track_key, p))
        {
            let published = self.storage.get_offline_cache(&entry.track_key)?
                .is_some_and(|old| Path::new(&old.file_path) == path);
            if published && verify_download(path, &entry.track).is_ok()
                && self.storage.pin_download(&entry.track_key, &path.to_string_lossy())?
            {
                return Ok(());
            }
        }
        self.publish_cache(&cache, entry, playing.as_deref(), max_cache_gb)?;
        staged.temporary = false;
        Ok(())
    }

    pub async fn cache_and_play_stream(
        &self,
        id: u64,
        primary: &Track,
        stream: &StreamSource,
        max_cache_gb: u64,
    ) -> Result<PathBuf> {
        let (cancel, cancelled) = tokio::sync::oneshot::channel();
        {
            let mut st = self.state.lock().unwrap();
            st.check_pending(id)?;
            st.pending_http = Some(cancel);
        }
        let prepare = async {
            let (mut file, entry, transfer) = self.stage_stream(Some(id), primary, stream).await?;
            let path = file.path.clone();
            if let Some(transfer) = transfer {
                let normalize = !self.state.lock().unwrap().raw_volume;
                let (playback, audio, complete) =
                    transfer.prepare(&path, stream.quality, normalize).await?;
                file.progressive = Some(playback);
                self.install(id, file, primary, &stream.resolved_from, audio)?;
                if !stream.cacheable {
                    return Ok(path);
                }
                let engine = self.clone();
                tokio::spawn(async move {
                    if let Ok(Ok(())) = complete.await {
                        let _ = tokio::task::spawn_blocking(move || {
                            if verify_download(Path::new(&entry.file_path), &entry.track).is_ok() {
                                engine.publish_playing(id, &entry, max_cache_gb);
                            }
                        }).await;
                    }
                });
            } else {
                self.play_file(
                    id, file, primary, &stream.resolved_from, false, Some(stream.quality),
                )?;
                if stream.cacheable {
                    self.publish_playing(id, &entry, max_cache_gb);
                }
            }
            Ok(path)
        };
        let prepare = std::pin::pin!(prepare);
        match futures_util::future::select(cancelled, prepare).await {
            futures_util::future::Either::Left(_) => Err(AudioError::Rejected("播放请求已取消".into())),
            futures_util::future::Either::Right((result, _)) => result,
        }
    }

    fn publish_playing(&self, id: u64, entry: &CachedEntry, max_cache_gb: u64) {
        let cache = self.cache.lock().unwrap();
        let mut st = self.state.lock().unwrap();
        // Progressive transfers normally finish after finish_play has cleared loading.
        let path = Path::new(&entry.file_path);
        if st.generation != id {
            return;
        }
        if let Some(active) = st.file.as_mut().filter(|file| file.path == path) {
            if self.publish_cache(&cache, entry, Some(path), max_cache_gb).is_ok() {
                active.temporary = false;
            }
        }
    }

    fn publish_cache(
        &self,
        cache: &CacheRoots,
        entry: &CachedEntry,
        playing: Option<&Path>,
        max_cache_gb: u64,
    ) -> Result<()> {
        if !cache.owns_entry(entry)? || fs::metadata(&entry.file_path)?.len() != entry.size_bytes {
            return Err(AudioError::Rejected(
                "缓存文件不可用，请检查缓存目录".into(),
            ));
        }
        // Online playback must not replace a saved download, even at another quality.
        let previous = match self.storage.get_offline_cache(&entry.track_key)? {
            Some(old) if old.downloaded && !entry.downloaded => {
                return Err(AudioError::Rejected("保留已有下载文件".into()));
            }
            Some(old) if cache.owns_entry(&old)? => Some(old.file_path),
            _ => None,
        };
        self.storage.upsert_offline_cache(entry)?;
        if let Some(previous) = previous {
            let old = Path::new(&previous);
            if old != Path::new(&entry.file_path) && Some(old) != playing {
                let _ = fs::remove_file(old);
            }
        }
        let budget = if max_cache_gb == 0 {
            auto_budget(&cache.current).ok()
        } else {
            Some(max_cache_gb.saturating_mul(GIB))
        };
        if let Some(bytes) = budget {
            let _ = cache.evict(&self.storage, playing, bytes);
        }
        Ok(())
    }

    fn play_file(
        &self,
        id: u64,
        mut file: PlaybackFile,
        primary: &Track,
        source: &str,
        cached_offline: bool,
        quality_hint: Option<Quality>,
    ) -> Result<()> {
        let st = self.state.lock().unwrap();
        st.check_pending(id)?;
        let preload = st.memory_playback && cached_offline;
        drop(st);
        if preload {
            file.preload(MEMORY_PLAYBACK_LIMIT)?;
            self.state.lock().unwrap().check_pending(id)?;
        }
        let decoder = open_decoder(&file.path, file.memory.clone())?;
        let mut status = audio_properties(&file.path, &decoder, quality_hint);
        status.cached_offline = cached_offline;
        let normalize = !self.state.lock().unwrap().raw_volume;
        let gain = estimate_safe_gain(open_decoder(&file.path, file.memory.clone())?, normalize)?;
        let audio = Prepared { decoder: Box::new(decoder), gain, status };
        self.install(id, file, primary, source, audio)
    }

    fn install(
        &self,
        id: u64,
        file: PlaybackFile,
        primary: &Track,
        source: &str,
        mut audio: Prepared,
    ) -> Result<()> {
        let status = &mut audio.status;
        if source != "local" {
            check_duration(primary, status.duration_sec)?;
        }
        if status.duration_sec == 0.0 {
            status.duration_sec = primary.duration_sec as f64;
        }
        status.current_track = Some(primary.clone());
        status.active_source = Some(source.to_owned());
        self.state.lock().unwrap().check_pending(id)?;
        let (reply, result) = mpsc::sync_channel(0);
        self.tx
            .send(AudioRequest::Play(Box::new(PlayFile {
                id,
                file,
                audio,
                reply,
            })))
            .map_err(|_| AudioError::Device("音频线程已退出".into()))?;
        result
            .recv_timeout(Duration::from_secs(5))
            .map_err(|e| AudioError::Device(format!("音频线程无响应: {e}")))?
    }

    pub fn pause(&self) {
        let mut st = self.state.lock().unwrap();
        if let Some(sink) = st.sink.as_ref().filter(|_| st.status.playing) {
            sink.pause();
            st.status.playing = false;
            st.changed();
        }
    }

    pub fn resume(&self) {
        let mut st = self.state.lock().unwrap();
        if let Some(sink) = st.sink.as_ref().filter(|s| !st.status.playing && !s.empty()) {
            sink.play();
            st.status.playing = true;
            st.changed();
        }
    }

    // Restored tracks have no active source until the user presses Play.
    pub fn restore_session(&self, mut status: PlayerStatus) {
        let mut st = self.state.lock().unwrap();
        status.queue_index = status.queue_index.min(status.queue.len().saturating_sub(1));
        status.current_track = status.queue.get(status.queue_index).cloned();
        status.playing = false;
        status.loading = false;
        status.active_source = None;
        status.cached_offline = false;
        status.sleep_remaining_sec = None;
        status.position_sec = clamp_position(status.position_sec, status.duration_sec);
        status.volume = status.volume.clamp(0.0, MAX_VOLUME);
        st.status = status;
        st.changed();
    }

    pub fn stop(&self) {
        let mut st = self.state.lock().unwrap();
        if let Some(sink) = st.sink.take() {
            sink.stop();
        }
        *st = SharedState {
            generation: st.generation.wrapping_add(1),
            revision: st.revision.wrapping_add(1),
            raw_volume: st.raw_volume,
            memory_playback: st.memory_playback,
            effects: st.effects.clone(),
            status: PlayerStatus {
                volume: st.status.volume,
                play_mode: st.status.play_mode,
                ..Default::default()
            },
            ..Default::default()
        };
    }

    pub fn set_volume(&self, vol: f32) {
        let mut st = self.state.lock().unwrap();
        let volume = vol.clamp(0.0, MAX_VOLUME);
        if st.status.volume == volume {
            return;
        }
        st.status.volume = volume;
        st.changed();
        if let Some(sink) = &st.sink {
            sink.set_volume(st.status.volume);
        }
    }

    pub fn set_normalization(&self, enabled: bool) {
        self.state.lock().unwrap().raw_volume = !enabled;
    }

    pub fn set_fade(&self, enabled: bool) {
        self.state.lock().unwrap().effects.set_fade(enabled);
    }

    pub fn set_memory_playback(&self, enabled: bool) {
        self.state.lock().unwrap().memory_playback = enabled;
    }

    pub fn set_effect(&self, preset: &str) -> Result<()> {
        self.state.lock().unwrap().effects.set_effect(preset)
    }

    /// Speed changes pitch by the same factor; positions remain in track seconds.
    pub fn set_speed(&self, speed: f32) -> Result<()> {
        self.state.lock().unwrap().effects.set_speed(speed)
    }

    pub fn seek(&self, position_sec: f64) -> Result<()> {
        let mut st = self.state.lock().unwrap();
        if st.sink.is_none()
            && st.status.current_track.is_some()
            && st.status.active_source.is_none()
        {
            st.status.position_sec = clamp_position(position_sec, st.status.duration_sec);
            st.changed();
            return Ok(());
        }
        let sink = st
            .sink
            .clone()
            .ok_or_else(|| AudioError::Rejected("当前没有正在播放的歌曲".into()))?;
        let position = clamp_position(position_sec, st.status.duration_sec);
        drop(st);
        let time = Duration::try_from_secs_f64(position)
            .map_err(|_| AudioError::Rejected("无效的播放时间".into()))?;
        sink.try_seek(time)
            .map_err(|e| AudioError::Rejected(format!("无法跳转播放进度：{e}")))?;
        let mut st = self.state.lock().unwrap();
        if st.sink.as_ref().is_some_and(|active| Arc::ptr_eq(active, &sink)) {
            st.changed();
        }
        Ok(())
    }

    pub fn set_queue(&self, tracks: Vec<Track>, start_index: usize) {
        let mut st = self.state.lock().unwrap();
        st.set_queue(tracks, start_index);
        st.changed();
    }

    pub fn cycle_mode(&self) {
        let mut st = self.state.lock().unwrap();
        st.status.play_mode = match st.status.play_mode {
            PlayMode::List => PlayMode::Single,
            PlayMode::Single => PlayMode::Shuffle,
            PlayMode::Shuffle => PlayMode::List,
        };
        st.changed();
    }

    pub fn queue_target(&self, delta: isize) -> Option<(usize, Track)> {
        self.state.lock().unwrap().target(delta)
    }

    pub fn set_sleep_timer(&self, seconds: Option<u32>) -> Result<()> {
        let mut st = self.state.lock().unwrap();
        st.sleep = match seconds {
            None => None,
            Some(0) if st.sink.is_some() => Some(SleepTimer::EndOfTrack),
            Some(0) => return Err(AudioError::Rejected("请先播放歌曲".into())),
            Some(sec @ 1..=86400) => Some(SleepTimer::Deadline(
                Instant::now() + Duration::from_secs(sec.into()),
            )),
            _ => return Err(AudioError::Rejected("定时暂停最多可设 24 小时".into())),
        };
        st.changed();
        Ok(())
    }

    pub fn take_playback_error(&self) -> Option<String> {
        self.state.lock().unwrap().playback_error.take()
    }

    pub fn take_finished_auto_next(&self) -> Option<(usize, Track)> {
        let mut st = self.state.lock().unwrap();
        st.expire_sleep(Instant::now());
        if st.status.loading || !st.finished {
            return None;
        }
        st.finished = false;
        st.target(if st.status.play_mode == PlayMode::Single {
            0
        } else {
            1
        })
    }

    // The desktop overlay needs a faster clock, not a copy of the entire queue.
    pub fn lyric_clock(&self) -> (f64, bool) {
        let st = self.state.lock().unwrap();
        (st.position(), st.status.playing)
    }

    /// Changes to the status snapshot, excluding the running clock and countdown.
    pub fn status_revision(&self) -> u64 {
        self.state.lock().unwrap().revision
    }

    pub fn progress(&self) -> (f64, Option<u32>) {
        self.state.lock().unwrap().progress()
    }

    pub fn status(&self) -> PlayerStatus {
        let st = self.state.lock().unwrap();
        let mut status = st.status.clone();
        (status.position_sec, status.sleep_remaining_sec) = st.progress();
        status
    }
}

fn clamp_position(seconds: f64, duration: f64) -> f64 {
    if duration > 0.0 {
        seconds.max(0.0).min(duration)
    } else {
        seconds.max(0.0)
    }
}

fn audio_properties(
    path: &Path,
    decoder: &Decoder<AudioInput>,
    hint: Option<Quality>,
) -> PlayerStatus {
    properties(path, decoder, hint, Probe::open(path).ok(), None)
}

fn properties<R: Read + Seek>(
    path: &Path,
    decoder: &impl Source,
    hint: Option<Quality>,
    probe: Option<Probe<R>>,
    length: Option<u64>,
) -> PlayerStatus {
    let tagged = probe
        .and_then(|probe| probe.guess_file_type().ok())
        .and_then(|probe| {
            probe
                .options(ParseOptions::new().read_tags(false))
                .read()
                .ok()
        });
    let props = tagged.as_ref().map(|audio| audio.properties());
    let duration = props
        .map(|p| p.duration())
        .filter(|d| !d.is_zero())
        .or_else(|| decoder.total_duration())
        .unwrap_or_default()
        .as_secs_f64();
    let bitrate = props
        .and_then(|p| p.audio_bitrate().or(p.overall_bitrate()))
        .filter(|&b| b > 0)
        .or_else(|| {
            if duration <= 0.0 {
                return None;
            }
            let bytes = length.or_else(|| path.metadata().ok().map(|m| m.len()))?;
            Some((bytes as f64 * 0.008 / duration).round() as u32)
        });
    let sample_rate = props
        .and_then(|p| p.sample_rate())
        .filter(|&r| r > 0)
        .unwrap_or_else(|| decoder.sample_rate().get());
    let depth = props.and_then(|p| p.bit_depth()).filter(|&b| b > 0);
    let format = match tagged.as_ref().map(|audio| audio.file_type()) {
        Some(FileType::Mpeg) => Some("MP3".into()),
        Some(FileType::Mp4) => Some("M4A".into()),
        Some(FileType::Vorbis) => Some("OGG".into()),
        Some(kind) => Some(format!("{kind:?}").to_ascii_uppercase()),
        None => path
            .extension()
            .and_then(|s| s.to_str())
            .map(str::to_ascii_uppercase),
    };
    let quality = match format.as_deref() {
        Some("FLAC" | "WAV" | "AIFF" | "APE" | "WAVPACK" | "ALAC") => {
            Some(if depth.is_some_and(|d| d > 16) || sample_rate > 48000 {
                Quality::HiRes
            } else {
                Quality::Lossless
            })
        }
        _ => bitrate
            .map(|b| {
                if b >= 192 {
                    Quality::High
                } else {
                    Quality::Standard
                }
            })
            .or(hint),
    };
    PlayerStatus {
        duration_sec: duration,
        quality,
        format,
        bitrate_kbps: bitrate,
        sample_rate_hz: Some(sample_rate),
        bit_depth: depth,
        ..Default::default()
    }
}

enum AudioInput {
    Disk(BufReader<File>),
    Memory(Cursor<AudioBytes>),
}

impl Read for AudioInput {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Disk(file) => file.read(buf),
            Self::Memory(cursor) => cursor.read(buf),
        }
    }
}

impl Seek for AudioInput {
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        match self {
            Self::Disk(file) => file.seek(pos),
            Self::Memory(cursor) => cursor.seek(pos),
        }
    }
}

fn open_decoder(path: &Path, memory: Option<AudioBytes>) -> Result<Decoder<AudioInput>> {
    let (len, input) = match memory {
        Some(bytes) => (bytes.0.len() as u64, AudioInput::Memory(Cursor::new(bytes))),
        None => {
            let file = File::open(path)?;
            (file.metadata()?.len(), AudioInput::Disk(BufReader::new(file)))
        }
    };
    // Symphonia needs the byte length for accurate duration and FLAC seeking.
    Decoder::builder()
        .with_data(input)
        .with_byte_len(len)
        .with_seekable(true)
        .build()
        .map_err(|e| AudioError::Rejected(format!("音频解码失败: {e}")))
}

fn install_playback(request: PlayFile, state: &Mutex<SharedState>, output: &mut output::Route) {
    let PlayFile { id, file, audio, reply } = request;
    let Prepared { decoder, gain, mut status } = audio;
    let prepare = || {
        let st = state.lock().unwrap();
        st.check_pending(id)?;
        let resume = st.resume_at(&status);
        let effects = st.effects.clone();
        drop(st);
        let next = output.prepare_playback()?;
        let device = next.as_ref().or(output.active.as_ref()).unwrap();
        let sink = effects.player(
            device.stream.mixer(),
            decoder.amplify(gain),
            status.duration_sec,
            file.progressive.as_ref().map(|p| p.clock.clone()),
        );
        if let Some((pos, _)) = resume.filter(|(pos, _)| !pos.is_zero()) {
            sink.try_seek(pos)
                .map_err(|e| AudioError::Rejected(format!("恢复播放进度失败: {e}")))?;
        }
        Ok((sink, resume, next))
    };
    let (sink, resume, next) = match prepare() {
        Ok(ready) => ready,
        Err(error) => {
            let _ = reply.send(Err(error));
            return;
        }
    };
    let mut st = state.lock().unwrap();
    // A request that timed out while opening the device must never start later.
    if let Err(error) = st.check_pending(id) {
        let _ = reply.send(Err(error));
        return;
    }
    if reply.send(Ok(())).is_err() {
        return;
    }
    if let Some(old) = st.sink.take() {
        old.stop();
    }
    status.volume = st.status.volume;
    status.play_mode = st.status.play_mode;
    status.queue = std::mem::take(&mut st.status.queue);
    status.queue_index = st.status.queue_index;
    status.loading = true;
    status.playing = resume.is_none_or(|(_, playing)| playing);
    sink.set_volume(status.volume);
    if status.playing {
        sink.play();
    }
    st.status = status;
    st.sink = Some(Arc::new(sink));
    st.gain = gain;
    st.file = Some(file);
    st.finished = false;
    st.active_generation = id;
    st.changed();
    drop(st);
    if let Some(device) = next {
        output.active = Some(device);
    }
}

fn run_audio_thread(
    rx: mpsc::Receiver<AudioRequest>,
    state: Arc<Mutex<SharedState>>,
    mut output: output::Route,
) {
    let mut ticks = 0u32;
    loop {
        match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(AudioRequest::Play(request)) => install_playback(*request, &state, &mut output),
            Ok(AudioRequest::Output { select, reply }) => {
                let _ = reply.send(output.selection(&state, select));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let mut st = state.lock().unwrap();
                st.poll_playback();
                st.expire_sleep(Instant::now());
                let idle = st.sink.is_none();
                drop(st);
                ticks = ticks.wrapping_add(1);
                if idle {
                    output.release();
                } else if ticks % 6 == 0 {
                    output.follow_device(&state);
                }
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn estimate_safe_gain(mut decoder: impl Source, normalize: bool) -> Result<f32> {
    if decoder.next().is_none() {
        return Err(AudioError::Rejected("音频内容为空".into()));
    }
    if !normalize {
        return Ok(1.0);
    }
    let rate = decoder.sample_rate().get() as usize;
    let ch = decoder.channels().get() as usize;
    let skip_samples = if decoder.try_seek(Duration::from_secs(8)).is_ok() {
        0
    } else {
        rate * ch * 8
    };
    Ok(sample_gain(decoder.skip(skip_samples).take(rate * ch * 3)))
}

fn sample_gain(samples: impl Iterator<Item = f32>) -> f32 {
    let mut sum_sq = 0.0f64;
    let mut count = 0usize;
    for sample in samples {
        let s = sample as f64;
        sum_sq += s * s;
        count += 1;
    }
    if count < 1024 {
        return 1.0;
    }
    let rms = (sum_sq / count as f64).sqrt();
    if rms < 0.005 {
        return 1.0;
    }
    let target = 0.14 / rms;
    (target as f32).clamp(0.65, 1.25)
}

fn check_duration(track: &Track, seconds: f64) -> Result<()> {
    if track.duration_sec >= 80 && seconds > 0.0 && (seconds < 55.0 || seconds * 2.0 <= track.duration_sec as f64) {
        return Err(AudioError::Rejected(format!(
            "检测到 {seconds:.0}s 试听截断片段（原曲 {}s），自动跳过换源",
            track.duration_sec
        )));
    }
    Ok(())
}

fn verify_download(path: &Path, track: &Track) -> Result<()> {
    let mut decoder = open_decoder(path, None)?;
    if decoder.next().is_none() {
        return Err(AudioError::Rejected("音频内容为空".into()));
    }
    check_duration(track, audio_properties(path, &decoder, None).duration_sec)
}

fn hash_key(key: &str) -> String {
    let mut h = Sha256::new();
    h.update(key.as_bytes());
    hex::encode(h.finalize())[..24].to_string()
}

fn sanitize_ext(ext: &str) -> String {
    let clean: String = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    if clean.is_empty() {
        "mp3".to_string()
    } else {
        clean
    }
}

type Aes128Ctr = ctr::Ctr128BE<aes::Aes128>;

fn init_aes128_ctr(hex_str: &str) -> Option<Aes128Ctr> {
    let raw = hex::decode(hex_str.trim()).ok()?;
    if raw.len() < 16 {
        return None;
    }
    let mut key = [0u8; 16];
    let mut iv = [0u8; 16];
    key.copy_from_slice(&raw[..16]);
    if raw.len() >= 32 {
        iv.copy_from_slice(&raw[16..32]);
    }
    Some(Aes128Ctr::new(&key.into(), &iv.into()))
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn temp_dir() -> PathBuf {
        let dir = std::env::temp_dir();
        #[cfg(unix)]
        let dir = dir.canonicalize().unwrap();
        dir
    }

    fn engine() -> AudioEngine {
        AudioEngine::new(temp_dir(), Arc::new(Storage::open_in_memory().unwrap())).unwrap()
    }

    fn track(id: &str) -> Track {
        Track {
            source: "qq".into(),
            id: id.into(),
            ..Default::default()
        }
    }

    #[test]
    fn only_latest_request_can_commit_and_stop_invalidates_it() {
        let audio = engine();
        audio.set_queue(vec![track("a"), track("b")], 0);
        let old = audio.begin_play(false);
        let latest = audio.begin_play(false);
        assert!(!audio.is_current(old));
        assert!(!audio.finish_play(old, QueueUpdate::Replace(vec![track("stale")], 0)));
        assert!(audio.status().loading);
        assert!(audio.finish_play(latest, QueueUpdate::Select(1)));
        assert!(audio.is_current(latest));
        assert_eq!(audio.queue_target(0).unwrap().1.id, "b");
        let failed = audio.begin_play(false);
        assert!(audio.finish_play(failed, QueueUpdate::Keep));
        assert!(!audio.status().loading);
        assert_eq!(audio.status().queue_index, 1);

        let pending = audio.begin_play(false);
        audio.state.lock().unwrap().status.current_track = Some(track("b"));
        audio.stop();
        assert!(!audio.is_current(pending));
        assert!(!audio.finish_play(pending, QueueUpdate::Replace(vec![track("late")], 0)));
        let stopped = audio.status();
        assert!(stopped.current_track.is_none() && stopped.queue.is_empty());
        assert!(!stopped.loading);
    }

    #[test]
    fn revision_tracks_controls_not_clock_reads_and_old_sessions_obey_the_volume_limit() {
        let audio = engine();
        let mut revision = audio.status_revision();
        let mut changed = || {
            let current = audio.status_revision();
            assert!(current > revision);
            revision = current;
        };
        audio.restore_session(PlayerStatus {
            queue: vec![track("a")],
            volume: 1.5,
            ..Default::default()
        });
        assert_eq!(audio.status().volume, 1.2);
        changed();
        audio.set_volume(0.5);
        changed();
        audio.set_volume(2.0);
        assert_eq!(audio.status().volume, 1.2);
        changed();
        audio.seek(12.0).unwrap();
        changed();
        audio.cycle_mode();
        changed();
        audio.set_queue(vec![track("a"), track("b")], 0);
        changed();
        audio.set_sleep_timer(Some(60)).unwrap();
        changed();
        assert_eq!(audio.progress(), (12.0, Some(60)));
        let request = audio.begin_play(false);
        changed();
        assert!(audio.finish_play(request, QueueUpdate::Keep));
        changed();
        audio.state.lock().unwrap().expire_sleep(Instant::now() + Duration::from_secs(61));
        changed();
        assert_eq!(audio.progress(), (12.0, None));
        audio.stop();
        changed();
        assert_eq!(audio.progress(), (0.0, None));
        assert_eq!(audio.status_revision(), revision);
    }

    #[test]
    fn playback_revision_distinguishes_natural_end_from_superseded_device_failure() {
        let audio = engine();
        audio.set_queue(vec![track("a"), track("b")], 0);
        let (sink, mut output) = Player::new();
        sink.append(rodio::source::SineWave::new(440.0));
        audio.state.lock().unwrap().sink = Some(Arc::new(sink));
        let queued = audio.status_revision();
        audio.resume();
        let playing = audio.status_revision();
        assert!(playing > queued);
        output.nth(4800);
        assert!(audio.progress().0 > 0.0);
        assert_eq!(audio.status_revision(), playing);
        audio.pause();
        assert!(audio.status_revision() > playing);
        let pending = audio.begin_play(false);
        let loading = audio.status_revision();
        audio.state.lock().unwrap().fail_playback("旧设备断开".into());
        assert!(audio.status_revision() > loading);
        assert!(audio.take_playback_error().is_none());
        assert!(audio.finish_play(pending, QueueUpdate::Select(0)));
        let ready = audio.status_revision();
        {
            let mut st = audio.state.lock().unwrap();
            st.sink = Some(Arc::new(Player::new().0));
            st.status.duration_sec = 12.0;
            st.poll_playback();
        }
        assert!(audio.status_revision() > ready);
        assert_eq!(audio.progress().0, 12.0);
        assert_eq!(audio.take_finished_auto_next().unwrap().0, 1);
        assert!(audio.take_playback_error().is_none());
    }

    #[test]
    fn sleep_pauses_pending_playback_and_consumes_only_one_end() {
        let audio = engine();
        let (sink, _output) = Player::new();
        sink.append(rodio::source::SineWave::new(440.0));
        audio.state.lock().unwrap().sink = Some(Arc::new(sink));
        audio.set_queue(vec![track("a"), track("b")], 0);
        audio.set_sleep_timer(Some(60)).unwrap();
        let request = audio.begin_play(false);
        let mut st = audio.state.lock().unwrap();
        st.expire_sleep(Instant::now() + Duration::from_secs(61));
        assert!(st.sink.as_ref().unwrap().is_paused());
        drop(st);
        assert!(!audio.is_current(request));
        assert!(!audio.status().loading);
        audio.set_sleep_timer(Some(0)).unwrap();
        audio.state.lock().unwrap().finished = true;
        assert!(audio.take_finished_auto_next().is_none());
        assert_eq!(audio.status().sleep_remaining_sec, None);
        audio.state.lock().unwrap().finished = true;
        assert_eq!(audio.take_finished_auto_next().unwrap().0, 1);
        audio.set_sleep_timer(Some(60)).unwrap();
        audio.set_sleep_timer(None).unwrap();
        assert_eq!(audio.status().sleep_remaining_sec, None);
    }

    #[test]
    fn single_play_inserts_after_current_and_reuses_existing_songs() {
        let audio = engine();
        for (song, index) in [("a", 0), ("c", 1), ("a", 0), ("b", 1)] {
            let id = audio.begin_play(false);
            assert!(audio.finish_play(id, QueueUpdate::Insert(&track(song))));
            assert_eq!(audio.status().queue_index, index);
        }
        let stale = audio.begin_play(false);
        let failed = audio.begin_play(false);
        assert!(!audio.finish_play(stale, QueueUpdate::Insert(&track("old"))));
        assert!(audio.finish_play(failed, QueueUpdate::Keep));
        assert_eq!(audio.queue_target(1).unwrap().1.id, "c");
        assert_eq!(audio.status().queue.len(), 3);
    }

    #[test]
    fn queue_candidates_do_not_commit_and_auto_next_respects_mode_and_loading() {
        let audio = engine();
        let id = audio.begin_play(false);
        assert!(audio.finish_play(id, QueueUpdate::Replace(vec![track("a"), track("b"), track("c")], 0)));
        assert_eq!(audio.queue_target(-1).unwrap().0, 2);
        assert_eq!(audio.status().queue_index, 0);
        audio.state.lock().unwrap().finished = true;
        assert_eq!(audio.take_finished_auto_next().unwrap().0, 1);
        assert!(audio.take_finished_auto_next().is_none());
        audio.cycle_mode();
        audio.state.lock().unwrap().finished = true;
        assert_eq!(audio.take_finished_auto_next().unwrap().0, 0);
        assert_eq!(audio.queue_target(1).unwrap().0, 1);
        audio.cycle_mode();
        audio.state.lock().unwrap().finished = true;
        assert!(matches!(audio.take_finished_auto_next().unwrap().0, 1 | 2));
        assert_eq!(audio.status().queue_index, 0);
        audio.set_queue(vec![track("only")], 12);
        assert_eq!(audio.queue_target(1).unwrap().0, 0);
        audio.cycle_mode();
        assert_eq!(audio.status().play_mode, PlayMode::List);
        audio.state.lock().unwrap().finished = true;
        let pending = audio.begin_play(false);
        assert!(audio.take_finished_auto_next().is_none());
        audio.finish_play(pending, QueueUpdate::Keep);
        assert!(audio.take_finished_auto_next().is_none());
    }

    #[test]
    fn restored_queue_is_silent_until_play_and_never_seeks_into_another_track() {
        let audio = engine();
        audio.restore_session(PlayerStatus {
            queue: vec![track("a"), track("b")],
            queue_index: 1,
            position_sec: 15.0,
            duration_sec: 42.0,
            playing: true,
            loading: true,
            sleep_remaining_sec: Some(30),
            ..Default::default()
        });
        let mut status = audio.status();
        assert!(!status.playing && !status.loading && status.sleep_remaining_sec.is_none());
        assert_eq!(status.current_track.as_ref().unwrap().id, "b");
        audio.seek(23.0).unwrap();
        assert_eq!(audio.lyric_clock(), (23.0, false));
        let st = audio.state.lock().unwrap();
        assert_eq!(st.resume_at(&status), Some((Duration::from_secs(23), true)));
        status.duration_sec = 23.0;
        assert_eq!(st.resume_at(&status), None);
        status.duration_sec = 42.0;
        status.current_track = Some(track("a"));
        assert_eq!(st.resume_at(&status), None);
    }

    #[test]
    fn preserve_position_only_applies_to_the_same_primary_and_keeps_pause() {
        let (sink, mut output) = Player::new();
        sink.append(rodio::source::SineWave::new(440.0));
        output.nth(4800);
        sink.pause();
        let position = sink.get_pos();
        assert!(position > Duration::ZERO);
        let mut st = SharedState {
            sink: Some(Arc::new(sink)),
            ..Default::default()
        };
        st.status.current_track = Some(track("a"));
        let mut next = st.status.clone();
        assert!(st.resume_at(&next).is_none());
        st.preserve_position = true;
        assert_eq!(st.resume_at(&next), Some((position, false)));
        next.duration_sec = 0.01;
        assert_eq!(
            st.resume_at(&next),
            Some((Duration::from_millis(10), false))
        );
        next.current_track.as_mut().unwrap().source = "netease".into();
        assert!(st.resume_at(&next).is_none());
    }

    #[test]
    fn rejects_long_preview_clips_without_rejecting_short_songs_or_unknown_lengths() {
        let mut song = track("clip");
        song.duration_sec = 240;
        for seconds in [30.0, 60.0, 90.0, 120.0] {
            assert!(matches!(check_duration(&song, seconds), Err(AudioError::Rejected(_))));
        }
        for seconds in [0.0, 237.0, 240.0] {
            check_duration(&song, seconds).unwrap();
        }
        song.duration_sec = 45;
        check_duration(&song, 45.0).unwrap();
    }

    #[test]
    fn bad_cache_is_not_a_device_error_and_bindings_are_not_followed() {
        let audio = engine();
        let primary = track("a");
        let provider = track("b");
        let (file, handle) = audio.stage_cache(&provider.key(), "mp3", 1).unwrap();
        drop(handle);
        std::fs::write(&file.path, b"not audio").unwrap();
        audio
            .storage
            .save_binding(&primary.key(), &provider)
            .unwrap();
        audio
            .storage
            .upsert_offline_cache(&CachedEntry {
                track_key: provider.key(),
                track: provider.clone(),
                file_path: file.path.to_string_lossy().into_owned(),
                ext: "mp3".into(),
                size_bytes: 9,
                lrc: None,
                trans_lrc: None,
                pinned: false,
                downloaded: false,
            })
            .unwrap();
        let id = audio.begin_play(false);
        assert!(!audio.try_play_offline(id, &primary, &primary).unwrap());
        assert!(matches!(
            audio.try_play_offline(id, &primary, &provider),
            Err(AudioError::Rejected(_))
        ));
        assert!(file.path.exists());
        assert!(audio
            .storage
            .get_offline_cache(&provider.key())
            .unwrap()
            .is_some());
    }

    fn write_one_second_wav(path: &Path) {
        // One second of 8 kHz mono 16-bit PCM with an intentionally incorrect extension.
        let mut wav = b"RIFF\xa4\x3e\0\0WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\
                        \x80\x3e\0\0\x02\0\x10\0data\x80\x3e\0\0"
            .to_vec();
        wav.resize(16044, 0);
        std::fs::write(path, wav).unwrap();
    }

    fn staged_wav(audio: &AudioEngine, id: &str) -> (PlaybackFile, CachedEntry) {
        let track = track(id);
        let key = track.key();
        let (file, handle) = audio.stage_cache(&key, "mp3", 1).unwrap();
        drop(handle);
        write_one_second_wav(&file.path);
        let entry = CachedEntry {
            track_key: key,
            track,
            file_path: file.path.to_string_lossy().into_owned(),
            ext: "mp3".into(),
            size_bytes: 16044,
            lrc: Some("歌词".into()),
            trans_lrc: None,
            pinned: false,
            downloaded: false,
        };
        (file, entry)
    }

    #[test]
    fn memory_playback_reopens_and_seeks_without_the_original_file() {
        let audio = engine();
        let (mut file, entry) = staged_wav(&audio, "memory");
        file.preload(entry.size_bytes).unwrap();
        fs::remove_file(&file.path).unwrap();
        let decoder = || open_decoder(&file.path, file.memory.clone()).unwrap();
        assert_eq!(estimate_safe_gain(decoder(), false).unwrap(), 1.0);
        let mut player = decoder();
        player.try_seek(Duration::from_millis(500)).unwrap();
        assert_eq!(player.count(), 4000);
        assert_eq!(decoder().count(), 8000);
    }

    #[test]
    fn oversized_audio_stays_disk_backed_and_memory_still_validates_content() {
        let audio = engine();
        let (mut file, entry) = staged_wav(&audio, "oversized");
        file.preload(entry.size_bytes - 1).unwrap();
        let decoder = open_decoder(&file.path, file.memory.clone()).unwrap();
        assert_eq!(decoder.count(), 8000);
        fs::write(&file.path, b"not audio").unwrap();
        assert!(open_decoder(&file.path, file.memory.clone()).is_err());
        file.preload(MEMORY_PLAYBACK_LIMIT).unwrap();
        assert!(matches!(
            open_decoder(&file.path, file.memory.clone()),
            Err(AudioError::Rejected(_))
        ));
    }

    #[test]
    fn downloads_validate_existing_cache_and_never_delete_active_or_unowned_files() {
        let audio = engine();
        let (file, mut entry) = staged_wav(&audio, "cache");
        let mut primary = entry.track.clone();
        let key = primary.key();
        audio.storage.upsert_offline_cache(&entry).unwrap();
        primary.duration_sec = 180;
        assert!(!audio.pin_cached_download(&primary).unwrap());
        primary.duration_sec = 1;
        assert!(audio.pin_cached_download(&primary).unwrap());
        let saved = audio.storage.get_offline_cache(&key).unwrap().unwrap();
        assert!(saved.downloaded && saved.pinned);
        assert_eq!(saved.lrc, entry.lrc);
        audio.state.lock().unwrap().file = Some(PlaybackFile::existing(file.path.clone()));
        assert!(audio.delete_download(&key).is_err());
        assert!(file.path.exists());

        let (staged, handle) = audio.stage_cache(&key, "mp3", 2).unwrap();
        drop(handle);
        write_one_second_wav(&staged.path);
        let mut download = entry.clone();
        download.file_path = staged.path.to_string_lossy().into_owned();
        download.downloaded = true;
        download.pinned = true;
        audio.commit_download(staged, &download, 0).unwrap();
        assert!(!Path::new(&download.file_path).exists());
        assert_eq!(
            audio
                .storage
                .get_offline_cache(&key)
                .unwrap()
                .unwrap()
                .file_path,
            entry.file_path
        );
        audio.state.lock().unwrap().file = None;
        audio.delete_download(&key).unwrap();
        assert!(!file.path.exists());
        assert!(audio.storage.get_offline_cache(&key).unwrap().is_none());

        let (other, handle) = audio.stage_cache("local:original", "mp3", 2).unwrap();
        drop(handle);
        entry.file_path = other.path.to_string_lossy().into_owned();
        audio.storage.upsert_offline_cache(&entry).unwrap();
        assert!(audio.delete_download(&key).is_err());
        assert!(other.path.is_file());
    }

    pub(super) fn test_dir() -> PathBuf {
        temp_dir().join(format!(
            "music1-test-{:016x}",
            RandomState::new().hash_one(0)
        ))
    }

    #[test]
    fn unavailable_initial_cache_does_not_block_startup_or_redirect_writes() {
        let storage = Arc::new(Storage::open_in_memory().unwrap());
        let unconfigured = AudioEngine::new(PathBuf::new(), storage.clone()).unwrap();
        let Err(AudioError::Io(error)) = unconfigured.stage_cache("test", "mp3", 0) else {
            panic!("an unset cache directory must never use the working directory");
        };
        assert!(error.to_string().contains("设置缓存目录"));
        let (blocker, handle) = engine().stage_cache("test", "tmp", 0).unwrap();
        drop(handle);
        let unavailable = blocker.path.join("offline");
        let audio = AudioEngine::new(&unavailable, storage).unwrap();
        assert!(matches!(
            audio.stage_cache("test", "mp3", 0),
            Err(AudioError::Io(_))
        ));
        let working = test_dir();
        audio.set_cache_dir(&working, 6).unwrap();
        assert!(working.read_dir().unwrap().next().is_none());
        assert!(audio.set_cache_dir(&unavailable, 7).is_err());
        assert!(audio.set_cache_dir(Path::new("relative"), 7).is_err());
        assert!(audio.set_cache_dir(&working.join(".."), 7).is_err());
        assert!(audio.set_cache_dir(&working, 1025).is_err());
        let saved = audio.storage.get_config().unwrap();
        assert_eq!(saved.max_cache_gb, 6);
        assert_eq!(Path::new(&saved.cache_dir), working);
        #[cfg(windows)]
        {
            audio.set_cache_dir(&working, 0).unwrap();
            assert_eq!(audio.storage.get_config().unwrap().max_cache_gb, 0);
            assert!((GIB..=15 * GIB).contains(&auto_budget(&working).unwrap()));
        }
        #[cfg(windows)]
        for path in [r"C:relative", r"\\server\share\cache", r"\\.\C:\cache"] {
            assert!(audio.set_cache_dir(Path::new(path), 7).is_err());
        }
        let (file, handle) = audio.stage_cache("test", "mp3", 1).unwrap();
        assert_eq!(file.path.parent(), Some(working.as_path()));
        drop(handle);
        drop(file);
        fs::remove_dir(working).unwrap();
    }

    #[test]
    fn switching_preserves_inflight_downloads_and_requires_trusted_history_after_restart() {
        let old = test_dir();
        let new = test_dir();
        let storage = Arc::new(Storage::open_in_memory().unwrap());
        let audio = AudioEngine::new(&old, storage.clone()).unwrap();
        let (staged, mut entry) = staged_wav(&audio, "download");
        entry.downloaded = true;
        entry.pinned = true;
        audio.clone().set_cache_dir(&new, 15).unwrap();
        audio.commit_download(staged, &entry, 0).unwrap();
        let (next, _) = staged_wav(&audio, "next");
        assert_eq!(next.path.parent(), Some(new.as_path()));
        assert!(audio.pin_cached_download(&entry.track).unwrap());
        let restarted = AudioEngine::new(&new, storage).unwrap();
        assert!(restarted.delete_download(&entry.track_key).is_err());
        restarted.register_cache_root(&old);
        assert!(restarted.pin_cached_download(&entry.track).unwrap());
        drop(next);
        let detached = test_dir();
        fs::rename(&old, &detached).unwrap();
        let (stream, replacement) = staged_wav(&restarted, "download");
        assert!(restarted
            .publish_cache(
                &restarted.cache.lock().unwrap(),
                &replacement,
                Some(&stream.path),
                0
            )
            .is_err());
        fs::rename(detached, &old).unwrap();
        assert!(restarted.publish_cache(
            &restarted.cache.lock().unwrap(), &replacement, Some(&stream.path), 15
        ).is_err());
        assert!(Path::new(&entry.file_path).exists());
        assert_eq!(restarted.storage.get_offline_cache(&entry.track_key).unwrap().unwrap().file_path, entry.file_path);
        restarted.delete_download(&entry.track_key).unwrap();
        assert!(!Path::new(&entry.file_path).exists());
        drop(stream);
        fs::remove_dir(old).unwrap();
        fs::remove_dir(new).unwrap();
    }

    #[test]
    fn clear_only_evicts_inactive_disposable_audio_under_trusted_roots() {
        let audio = engine();
        let (active, playing) = staged_wav(&audio, "active");
        let (download, mut saved) = staged_wav(&audio, "saved");
        let (favorite, liked) = staged_wav(&audio, "favorite");
        let (disposable, old) = staged_wav(&audio, "old");
        let other = test_dir();
        let foreign = AudioEngine::new(&other, audio.storage.clone()).unwrap();
        let (untrusted, outside) = staged_wav(&foreign, "outside");
        saved.downloaded = true;
        audio
            .storage
            .add_tracks_to_playlist("favorites", std::slice::from_ref(&liked.track))
            .unwrap();
        for entry in [&playing, &saved, &liked, &old, &outside] {
            audio.storage.upsert_offline_cache(entry).unwrap();
        }
        audio.state.lock().unwrap().file = Some(PlaybackFile::existing(active.path.clone()));
        assert_eq!(audio.clear_cache().unwrap(), 1);
        assert!(!disposable.path.exists());
        assert!(active.path.exists() && download.path.exists() && favorite.path.exists());
        assert!(untrusted.path.exists());
        audio.stop();
        audio.register_cache_root(&other);
        assert_eq!(audio.clear_cache().unwrap(), 2);
        assert!(!active.path.exists() && !untrusted.path.exists());
        assert!(download.path.exists() && favorite.path.exists());
        fs::remove_dir(other).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlink_ancestors_are_never_followed_for_staging_or_eviction() {
        let root = test_dir();
        let alias = test_dir();
        let audio = AudioEngine::new(&root, Arc::new(Storage::open_in_memory().unwrap())).unwrap();
        let (file, mut entry) = staged_wav(&audio, "target");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        assert!(audio.set_cache_dir(&alias.join("child"), 15).is_err());
        assert!(!root.join("child").exists());
        audio.register_cache_root(&alias);
        entry.file_path = alias
            .join(file.path.file_name().unwrap())
            .to_string_lossy()
            .into_owned();
        audio.storage.upsert_offline_cache(&entry).unwrap();
        assert_eq!(audio.clear_cache().unwrap(), 0);
        assert!(file.path.is_file());
        fs::remove_file(alias).unwrap();
        drop(file);
        fs::remove_dir(root).unwrap();
    }

    #[test]
    fn rejected_stages_do_not_overwrite_good_audio_and_metadata_uses_content() {
        let dir = temp_dir();
        let (good, handle) = PlaybackFile::stage(&dir, "audio-test", "mp3", 1).unwrap();
        drop(handle);
        write_one_second_wav(&good.path);
        let (bad, handle) = PlaybackFile::stage(&dir, "audio-test", "mp3", 1).unwrap();
        drop(handle);
        let path = bad.path.clone();
        assert_ne!(good.path, path);
        drop(bad);
        assert!(!path.exists());

        let mut decoder = open_decoder(&good.path, None).unwrap();
        decoder.try_seek(Duration::from_millis(500)).unwrap();
        assert_eq!(decoder.count(), 4000);
        let decoder = open_decoder(&good.path, None).unwrap();
        let status = audio_properties(&good.path, &decoder, Some(Quality::Standard));
        assert_eq!(status.format.as_deref(), Some("WAV"));
        assert_eq!(status.sample_rate_hz, Some(8000));
        assert_eq!(status.bit_depth, Some(16));
        assert_eq!(status.quality, Some(Quality::Lossless));
        assert_eq!(status.duration_sec, 1.0);
    }
}
