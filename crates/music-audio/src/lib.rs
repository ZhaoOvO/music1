use aes::cipher::{KeyIvInit, StreamCipher};
use futures_util::StreamExt;
use lofty::config::ParseOptions;
use lofty::file::{AudioFile, FileType, TaggedFileExt};
use lofty::probe::Probe;
use music_model::{CachedEntry, Normalization, PlayMode, PlayerStatus, Quality, StreamSource, Track};
use music_storage::Storage;
use reqwest::Client;
use rodio::{Player, Source};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File};
use std::hash::{BuildHasher, RandomState};
use std::io::{self, BufReader, Cursor, Read, Seek, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering::{Acquire, Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

mod ape;
#[cfg(windows)]
mod asio;
mod decoder;
#[cfg(windows)]
mod direct;
mod effects;
#[cfg(windows)]
mod exclusive;
mod gain;
mod gapless;
mod output;
mod progressive;
mod repeat;
mod visualizer;
mod vocals;
pub use gapless::Preload;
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

pub fn check_cache_dir(dir: &Path, create: bool) -> io::Result<()> {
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

pub fn plain_cache_file(path: &Path) -> bool {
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
const MAX_VOLUME: f32 = 1.0;

// Share the encoded bytes, not decoded PCM, across device switches.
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
    PlaybackChanged,
    Output {
        select: Option<OutputPreference>,
        reply: mpsc::SyncSender<Result<OutputSelection>>,
    },
}

enum SourceData {
    Mixed(progressive::Pcm),
    #[cfg(windows)]
    Direct(Arc<direct::Track>),
}

enum Sink {
    Mixed(Player),
    #[cfg(windows)]
    Direct(Arc<direct::Track>),
}

impl Sink {
    fn pause(&self) {
        match self {
            Self::Mixed(player) => player.pause(),
            #[cfg(windows)]
            Self::Direct(track) => track.paused.store(true, std::sync::atomic::Ordering::Release),
        }
    }

    fn play(&self) {
        match self {
            Self::Mixed(player) => player.play(),
            #[cfg(windows)]
            Self::Direct(track) => track.paused.store(false, std::sync::atomic::Ordering::Release),
        }
    }

    fn stop(&self) {
        match self {
            Self::Mixed(player) => player.stop(),
            #[cfg(windows)]
            Self::Direct(_) => self.pause(),
        }
    }

    fn empty(&self) -> bool {
        match self {
            Self::Mixed(player) => player.empty(),
            #[cfg(windows)]
            Self::Direct(track) => track.finished.load(std::sync::atomic::Ordering::Acquire),
        }
    }

    fn set_volume(&self, volume: f32) {
        match self {
            Self::Mixed(player) => player.set_volume(volume),
            #[cfg(windows)]
            Self::Direct(track) => track.muted.store(volume == 0.0, std::sync::atomic::Ordering::Relaxed),
        }
    }
}

struct Prepared {
    decoder: SourceData,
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
    normalize: Normalization,
    gapless: bool,
    transition: gapless::Transition,
    lyric_delays: output::LyricDelays,
    memory_playback: bool,
    status: PlayerStatus,
    sink: Option<Arc<Sink>>,
    direct: output::DirectOptions,
    before_mute: Option<f32>,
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

    fn output_delay(&self) -> f64 {
        let output = &self.status.output;
        let Some(format) = &output.format else { return 0.0 };
        if self.status.direct { return 0.0; }
        // Exclusive output prepares the next period while WASAPI plays the previous one.
        let periods = if output.exclusive { 2.0 } else { 1.0 };
        f64::from(output.buffer_frames.unwrap_or_default()) * periods / f64::from(format.rate)
    }

    fn signal(&self) -> Option<output::Signal> {
        self.file.as_ref()?.progressive.as_ref().map(progressive::Playback::signal)
    }

    fn position(&self) -> f64 {
        self.file.as_ref().and_then(|f| f.progressive.as_ref()).filter(|_| self.sink.is_some())
            .map_or(self.status.position_sec, |p| {
                clamp_position(p.clock.position().as_secs_f64(), self.status.duration_sec)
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
        self.reset_transition();
        self.status.loop_range = None;
        let Some(sink) = &self.sink else { return };
        self.status.position_sec = self.position();
        sink.stop();
        self.sink = None;
        self.file = None;
        self.status.playing = false;
        self.status.output = Default::default();
        self.status.direct = false;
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
        self.promote();
        let Some(sink) = &self.sink else { return };
        let empty = sink.empty();
        let failure = self.file.as_ref()
            .and_then(|file| file.progressive.as_ref())
            .and_then(progressive::Playback::failure);
        if let Some(error) = failure {
            self.fail_playback(error.clone());
        } else if empty {
            self.reset_transition();
            self.status.loop_range = None;
            self.status.playing = false;
            self.status.position_sec = self.status.duration_sec;
            self.status.output = Default::default();
            self.status.direct = false;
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
                    self.status.pending_track = None;
                    self.status.pending_seek_sec = None;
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
        self.reset_transition();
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

    fn evict(&self, storage: &Storage, playing: Option<&Path>, upcoming: Option<&Path>, bytes: u64) -> Result<usize> {
        let removed = storage.enforce_cache_budget(bytes, |key, path| {
            Some(path) != playing && Some(path) != upcoming && self.owns_cache_file(key, path)
        })?;
        Ok(removed.len())
    }
}

#[derive(Clone)]
pub struct AudioEngine {
    wake: Arc<tokio::sync::Notify>,
    tx: mpsc::Sender<AudioRequest>,
    state: Arc<Mutex<SharedState>>,
    // Keep an offline file protected from lookup through decoder installation.
    cache: Arc<Mutex<CacheRoots>>,
    storage: Arc<Storage>,
    client: Client,
}

impl AudioEngine {
    pub fn new(cache_dir: impl AsRef<Path>, storage: Arc<Storage>) -> Result<Self> {
        let output = output::Route::new(storage.clone())?;
        let state = Arc::new(Mutex::new(SharedState {
            direct: output.options(),
            status: PlayerStatus {
                volume: 0.85,
                ..Default::default()
            },
            ..Default::default()
        }));

        let (tx, rx) = mpsc::channel();
        let thread_state = state.clone();

        std::thread::Builder::new()
            .name("music1-audio".to_string())
            .spawn(move || run_audio_thread(rx, thread_state, output))
            .map_err(|e| AudioError::Device(e.to_string()))?;

         let client = music_storage::network::client()
            .timeout(Duration::from_secs(120))
            .connect_timeout(Duration::from_secs(8))
            .build()?;

        Ok(Self {
            wake: Arc::default(),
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

    pub fn owned_audio_file(&self, entry: &CachedEntry) -> bool {
        self.cache.lock().unwrap().owns_entry(entry).unwrap_or(false)
    }

    pub fn clear_cache(&self) -> Result<usize> {
        let cache = self.cache.lock().unwrap();
        self.state.lock().unwrap().reset_transition();
        cache
            .evict(&self.storage, self.playing_path().as_deref(), None, 0)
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

    pub fn begin_play(&self, track: &Track, preserve_position: bool) -> u64 {
        let mut st = self.state.lock().unwrap();
        st.reset_transition();
        st.generation = st.generation.wrapping_add(1);
        st.pending_http = None;
        st.preserve_position = preserve_position;
        st.status.pending_track = Some(track.clone());
        st.status.pending_seek_sec = None;
        st.status.loading = true;
        st.finished = false;
        st.playback_error = None;
        st.changed();
        st.generation
    }

    pub fn is_current(&self, id: u64) -> bool {
        self.state.lock().unwrap().generation == id
    }

    pub fn current_track(&self) -> Option<Track> {
        self.state.lock().unwrap().status.current_track.clone()
    }

    pub fn replace_cover(&self, key: &str, url: Option<String>) {
        let mut st = self.state.lock().unwrap();
        let status = &mut st.status;
        let Some(current) = status.current_track.as_mut().filter(|t| t.key() == key) else { return };
        for track in &mut status.queue {
            if track.source == current.source && track.id == current.id {
                track.cover_url.clone_from(&url);
            }
        }
        current.cover_url = url;
        st.changed();
    }

    pub fn fill_cover(&self, id: u64, url: &str) {
        let mut st = self.state.lock().unwrap();
        if st.active_generation != id { return; }
        let status = &mut st.status;
        let Some(track) = &mut status.current_track else { return };
        if track.cover_url.as_deref().is_some_and(|s| !s.trim().is_empty()) { return; }
        track.cover_url = Some(url.to_owned());
        if let Some(item) = status.queue.get_mut(status.queue_index) {
            if item.source == track.source && item.id == track.id && item.cover_url.as_deref().is_none_or(|s| s.trim().is_empty()) {
                item.cover_url.clone_from(&track.cover_url);
            }
        }
        st.changed();
    }

    pub fn finish_play(&self, id: u64, update: QueueUpdate<'_>) -> bool {
        let mut st = self.state.lock().unwrap();
        if st.check_pending(id).is_err() {
            return false;
        }
        st.status.loading = false;
        st.status.pending_track = None;
        st.status.pending_seek_sec = None;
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
        let mut st = self.state.lock().unwrap();
        if st.upcoming_path() == Some(path) { st.reset_transition(); }
        if st.file.as_ref().is_some_and(|f| f.path == path) {
            return Err(AudioError::Rejected(
                "该文件正在使用，请停止播放后再删除".into(),
            ));
        }
        drop(st);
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
        playback: bool,
    ) -> Result<(PlaybackFile, CachedEntry, Option<progressive::Transfer>)> {
        let check_pending = || match play_id {
            Some(id) => self.state.lock().unwrap().check_pending(id),
            None => Ok(()),
        };
        check_pending()?;
        let key = primary.key();
        let ext = sanitize_ext(&stream.ext);
        let (staged, handle) = self.stage_cache(&key, &ext, play_id.unwrap_or_default())?;
        let (resp, ranged) = progressive::request(&self.client, stream, playback).await?;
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
            pinned: !playback,
            downloaded: !playback,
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
        let (staged, entry, _) = self.stage_stream(None, primary, stream, false).await?;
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
        let next = self.state.lock().unwrap().upcoming_path().map(Path::to_owned);
        self.publish_cache(&cache, entry, playing.as_deref(), next.as_deref(), max_cache_gb)?;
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
            let (mut file, entry, transfer) = self.stage_stream(Some(id), primary, stream, true).await?;
            let path = file.path.clone();
            if let Some(transfer) = transfer {
                let (normalize, direct) = {
                    let st = self.state.lock().unwrap();
                    (st.normalize, st.direct.clone())
                };
                let (playback, audio, complete) =
                    transfer.prepare(&path, stream.quality, normalize, direct).await?;
                file.progressive = Some(playback);
                self.install(id, file, primary, &stream.resolved_from, audio)?;
                if stream.cacheable { self.cache_when_ready(id, entry, Some(complete), max_cache_gb); }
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

    fn cache_when_ready(&self, id: u64, entry: CachedEntry, complete: Option<tokio::task::JoinHandle<Result<()>>>, limit: u64) {
        let engine = self.clone();
        tokio::spawn(async move {
            if let Some(task) = complete {
                if !matches!(task.await, Ok(Ok(()))) { return; }
            }
            let _ = tokio::task::spawn_blocking(move || {
                if engine.is_current(id) && verify_download(Path::new(&entry.file_path), &entry.track).is_ok() {
                    engine.publish_playing(id, &entry, limit);
                }
            }).await;
        });
    }

    fn publish_playing(&self, id: u64, entry: &CachedEntry, max_cache_gb: u64) {
        let cache = self.cache.lock().unwrap();
        let mut st = self.state.lock().unwrap();
        // Progressive transfers normally finish after finish_play has cleared loading.
        let path = Path::new(&entry.file_path);
        if st.generation != id {
            return;
        }
        if st.file.as_ref().is_some_and(|file| file.path == path)
            && self.publish_cache(&cache, entry, Some(path), st.upcoming_path(), max_cache_gb).is_ok()
        {
            st.file.as_mut().unwrap().temporary = false;
        }
    }

    fn publish_cache(
        &self,
        cache: &CacheRoots,
        entry: &CachedEntry,
        playing: Option<&Path>,
        upcoming: Option<&Path>,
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
            if old != Path::new(&entry.file_path) && Some(old) != playing && Some(old) != upcoming {
                let _ = fs::remove_file(old);
            }
        }
        let budget = if max_cache_gb == 0 {
            auto_budget(&cache.current).ok()
        } else {
            Some(max_cache_gb.saturating_mul(GIB))
        };
        if let Some(bytes) = budget {
            let _ = cache.evict(&self.storage, playing, upcoming, bytes);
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
        let normalize = st.normalize;
        let direct = st.direct.clone();
        drop(st);
        if preload {
            file.preload(MEMORY_PLAYBACK_LIMIT)?;
            self.state.lock().unwrap().check_pending(id)?;
        }
        let (playback, mut audio) = progressive::Input::from_file(&file)
            .prepare(quality_hint, normalize, &direct)?;
        audio.status.cached_offline = cached_offline;
        file.progressive = Some(playback);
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
        let timeout = if matches!(audio.decoder, SourceData::Mixed(_)) { 5 } else { 12 };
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
            .recv_timeout(Duration::from_secs(timeout))
            .map_err(|e| AudioError::Device(format!("音频线程无响应: {e}")))?
    }

    pub fn pause(&self) {
        let mut st = self.state.lock().unwrap();
        st.promote();
        if let Some(sink) = st.sink.as_ref().filter(|_| st.status.playing) {
            sink.pause();
            st.status.playing = false;
            st.changed();
            let _ = self.tx.send(AudioRequest::PlaybackChanged);
        }
    }

    pub fn resume(&self) {
        let mut st = self.state.lock().unwrap();
        st.promote();
        if let Some(sink) = st.sink.as_ref().filter(|s| !st.status.playing && !s.empty()) {
            if let Some(playback) = st.file.as_ref().and_then(|f| f.progressive.as_ref()) {
                let clock = &playback.clock;
                clock.audible_from.store(clock.position.load(Relaxed), Relaxed);
            }
            sink.play();
            st.status.playing = true;
            st.changed();
            let _ = self.tx.send(AudioRequest::PlaybackChanged);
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
        status.output = Default::default();
        status.direct = false;
        status.position_sec = clamp_position(status.position_sec, status.duration_sec);
        status.volume = status.volume.clamp(0.0, MAX_VOLUME);
        st.status = status;
        st.changed();
    }

    pub fn stop(&self) {
        let mut st = self.state.lock().unwrap();
        st.reset_transition();
        if let Some(sink) = st.sink.take() {
            sink.stop();
            let _ = self.tx.send(AudioRequest::PlaybackChanged);
        }
        *st = SharedState {
            generation: st.generation.wrapping_add(1),
            revision: st.revision.wrapping_add(1),
            normalize: st.normalize,
            gapless: st.gapless,
            lyric_delays: std::mem::take(&mut st.lyric_delays),
            direct: st.direct.clone(),
            before_mute: st.before_mute,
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
        st.promote();
        let mut volume = vol.clamp(0.0, MAX_VOLUME);
        if !volume.is_finite() || st.status.volume == volume {
            return;
        }
        if st.status.direct {
            if volume == 0.0 {
                st.before_mute = Some(st.status.volume);
            } else if st.status.volume == 0.0 {
                volume = st.before_mute.take().unwrap_or(volume);
            } else {
                return;
            }
        } else {
            st.before_mute = None;
        }
        st.status.volume = volume;
        st.sync_queued_mute();
        st.changed();
        if let Some(sink) = &st.sink {
            sink.set_volume(st.status.volume);
        }
    }

    pub fn set_normalization(&self, mode: Normalization) {
        let mut st = self.state.lock().unwrap();
        if st.normalize != mode {
            st.normalize = mode;
            st.reset_transition();
        }
    }

    pub fn set_fade(&self, enabled: bool) {
        let mut st = self.state.lock().unwrap();
        if st.effects.fading() != enabled {
            st.effects.set_fade(enabled);
            st.reset_transition();
        }
    }

    pub fn set_memory_playback(&self, enabled: bool) {
        let mut st = self.state.lock().unwrap();
        if st.memory_playback != enabled {
            st.memory_playback = enabled;
            st.reset_transition();
        }
    }

    pub fn set_effect(&self, preset: &str) -> Result<()> {
        self.state.lock().unwrap().effects.set_effect(preset)
    }

    pub fn seek(&self, position_sec: f64) -> Result<()> {
        let mut st = self.state.lock().unwrap();
        if !position_sec.is_finite() {
            return Err(AudioError::Rejected("无效的播放时间".into()));
        }
        // The old sink stays live until a replacement is ready. Never send the new
        // track's seek to that sink, and let another click supersede this target.
        if st.status.pending_track.is_some() {
            st.status.pending_seek_sec = Some(position_sec.max(0.0));
            st.changed();
            return Ok(());
        }
        if st.sink.is_none()
            && st.status.current_track.is_some()
            && st.status.active_source.is_none()
        {
            st.status.position_sec = clamp_position(position_sec, st.status.duration_sec);
            st.changed();
            return Ok(());
        }
        st.promote();
        let position = clamp_position(position_sec, st.status.duration_sec);
        if st.status.loop_range.is_some_and(|[a, b]| position < a || position >= b) {
            st.status.loop_range = None;
            st.reset_transition();
        }
        let playback = st.file.as_ref().and_then(|file| file.progressive.as_ref())
            .ok_or_else(|| AudioError::Rejected("当前没有正在播放的歌曲".into()))?;
        let time = Duration::try_from_secs_f64(position)
            .map_err(|_| AudioError::Rejected("无效的播放时间".into()))?;
        playback.clock.request_seek(time);
        st.changed();
        Ok(())
    }

    pub fn set_queue(&self, tracks: Vec<Track>, start_index: usize) {
        let mut st = self.state.lock().unwrap();
        st.set_queue(tracks, start_index);
        st.changed();
    }

    pub fn cycle_mode(&self) {
        let mut st = self.state.lock().unwrap();
        st.reset_transition();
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
        if seconds == Some(0) {
            st.status.loop_range = None;
            st.reset_transition();
        }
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

    /// Audible seconds, transport playing, and whether highlights may advance between samples.
    pub fn lyric_clock(&self) -> (f64, bool, bool) {
        let st = self.state.lock().unwrap();
        let playing = st.status.playing;
        let offset = st.lyric_delay();
        let calibrated = |seconds: f64, advancing| (
            clamp_position((seconds - offset).max(0.0), st.status.duration_sec), playing, advancing,
        );
        let Some(clock) = st.clock().filter(|_| playing && st.status.output.format.is_some()) else {
            return calibrated(st.position(), false);
        };
        if clock.pending_seek().is_some() || clock.buffering.load(Acquire) {
            return calibrated(st.position(), false);
        }
        let floor = if st.status.direct { 0.0 } else { Duration::from_nanos(clock.audible_from.load(Relaxed)).as_secs_f64() };
        let audible = clock.position().as_secs_f64() - st.output_delay();
        calibrated(audible.max(floor), audible > floor && audible > offset)
    }

    /// Changes to the status snapshot, excluding the running clock and countdown.
    pub fn status_revision(&self) -> u64 {
        self.state.lock().unwrap().revision
    }

    pub fn progress(&self) -> (f64, Option<u32>) {
        self.state.lock().unwrap().progress()
    }

    pub fn status(&self) -> PlayerStatus {
        let mut st = self.state.lock().unwrap();
        st.promote();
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

struct AudioInfo {
    rate: u32,
    depth: Option<u8>,
    duration: Option<Duration>,
}

impl From<&decoder::Decoded> for AudioInfo {
    fn from(decoder: &decoder::Decoded) -> Self {
        Self {
            rate: decoder.dsd_rate.unwrap_or_else(|| decoder.source.sample_rate().get()),
            depth: decoder.depth,
            duration: decoder.source.total_duration(),
        }
    }
}

fn properties<R: Read + Seek>(
    path: &Path,
    info: AudioInfo,
    hint: Option<Quality>,
    probe: Option<Probe<R>>,
    length: Option<u64>,
) -> PlayerStatus {
    let mut format = path.extension().and_then(|s| s.to_str()).map(str::to_ascii_uppercase);
    let properties = probe.and_then(|p| p.guess_file_type().ok()).and_then(|probe| {
        let options = ParseOptions::new().read_tags(false);
        if probe.file_type() == Some(FileType::WavPack) {
            let audio = lofty::wavpack::WavPackFile::read_from(&mut probe.into_inner(), options).ok()?;
            let props = *audio.properties();
            format = Some(if props.is_lossless() { "WAVPACK" } else { "WAVPACK HYBRID" }.into());
            return Some(props.into());
        }
        if probe.file_type() == Some(FileType::Mp4) {
            use lofty::mp4::{Mp4Codec, Mp4File};
            let audio = Mp4File::read_from(&mut probe.into_inner(), options).ok()?;
            format = Some(match audio.properties().codec() {
                Mp4Codec::ALAC => "ALAC",
                Mp4Codec::FLAC => "FLAC",
                _ => "M4A",
            }.into());
            return Some(audio.properties().clone().into());
        }
        let audio = probe.options(options).read().ok()?;
        format = Some(match audio.file_type() {
            FileType::Mpeg if matches!(format.as_deref(), Some("MP1" | "MP2")) => format.take()?,
            FileType::Mpeg => "MP3".into(),
            FileType::Vorbis => "OGG".into(),
            kind => format!("{kind:?}").to_ascii_uppercase(),
        });
        Some(audio.properties().clone())
    });
    let props = properties.as_ref();
    let duration = info.duration
        .filter(|d| !d.is_zero())
        .or_else(|| props.map(|p| p.duration()))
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
    let sample_rate = info.rate;
    let depth = info.depth.or_else(|| props.and_then(|p| p.bit_depth()).filter(|&b| b > 0));
    let lossless = match format.as_deref() {
        Some("FLAC" | "WAV" | "WAVE" | "W64" | "AIF" | "AIFF" | "AIFC" | "APE" | "WAVPACK" | "ALAC" | "TTA" | "DSF" | "DFF") => true,
        Some("MKA" | "CAF" | "AU" | "SND" | "WMA" | "WV") => info.depth.is_some(),
        _ => false,
    };
    let quality = if lossless {
        Some(if depth.is_some_and(|d| d > 16) || sample_rate > 48000 {
            Quality::HiRes
        } else {
            Quality::Lossless
        })
    } else {
        bitrate.map(|b| if b >= 192 { Quality::High } else { Quality::Standard }).or(hint)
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
    Range(BufReader<progressive::Reader>),
}

impl Read for AudioInput {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Disk(file) => file.read(buf),
            Self::Memory(cursor) => cursor.read(buf),
            Self::Range(reader) => reader.read(buf),
        }
    }
}

impl Seek for AudioInput {
    fn seek(&mut self, pos: io::SeekFrom) -> io::Result<u64> {
        match self {
            Self::Disk(file) => file.seek(pos),
            Self::Memory(cursor) => cursor.seek(pos),
            Self::Range(reader) => reader.seek(pos),
        }
    }
}

fn install_playback(request: PlayFile, state: &Mutex<SharedState>, output: &mut output::Route) {
    let PlayFile { id, file, audio, reply } = request;
    let Prepared { decoder, gain, mut status } = audio;
    let prepare = || {
        let st = state.lock().unwrap();
        st.check_pending(id)?;
        let effects = st.effects.clone();
        drop(st);
        let playback = file.progressive.as_ref().unwrap();
        output.attach(playback, decoder, gain, status.duration_sec, effects)
    };
    let (sink, next) = match prepare() {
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
    // Read the last target only now: opening the device can race another seek.
    let resume = st.resume_at(&status);
    let target = st.status.pending_seek_sec
        .map(|sec| clamp_position(sec, status.duration_sec))
        .or_else(|| resume.map(|(pos, _)| pos.as_secs_f64()));
    if let Some(sec) = target.filter(|&s| s > 0.0) {
        let Ok(pos) = Duration::try_from_secs_f64(sec) else {
            let _ = reply.send(Err(AudioError::Rejected("无效的播放时间".into())));
            return;
        };
        file.progressive.as_ref().unwrap().clock.request_seek(pos);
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
    if let Some(device) = next {
        output.active = Some(device);
    }
    status.output = output.current();
    status.direct = !matches!(sink, Sink::Mixed(_));
    st.status = status;
    st.sink = Some(Arc::new(sink));
    st.gain = gain;
    st.file = Some(file);
    st.finished = false;
    st.active_generation = id;
    st.changed();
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
            Ok(AudioRequest::PlaybackChanged) => output.follow_device(&state, false),
            Ok(AudioRequest::Output { select, reply }) => {
                let _ = reply.send(output.selection(&state, select));
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                let mut st = state.lock().unwrap();
                st.poll_playback();
                st.expire_sleep(Instant::now());
                drop(st);
                ticks = ticks.wrapping_add(1);
                output.follow_device(&state, ticks % 6 == 0);
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn sample_gain(samples: impl Iterator<Item = f32>) -> f32 {
    let mut sum_sq = 0.0f64;
    let mut peak = 0.0f32;
    let mut count = 0usize;
    for sample in samples {
        peak = peak.max(sample.abs());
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
    let target = (0.18 / rms) as f32;
    target.clamp(0.85, 1.25).min(1.0 / peak)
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
    let mut decoder = progressive::Input::from_file(&PlaybackFile::existing(path.to_owned())).decode()?;
    if decoder.source.next().is_none() {
        return Err(AudioError::Rejected(decoder.failure.get().cloned().unwrap_or_else(|| "音频内容为空".into())));
    }
    check_duration(track, properties(path, (&decoder).into(), None, Probe::open(path).ok(), None).duration_sec)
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
