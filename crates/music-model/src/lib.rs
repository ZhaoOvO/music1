use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    Standard,
    #[default]
    High,
    Lossless,
    #[serde(rename = "hires", alias = "hi_res")]
    HiRes,
}

impl Quality {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::High => "high",
            Self::Lossless => "lossless",
            Self::HiRes => "hires",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Track {
    pub id: String,
    pub source: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_sec: u32,
    pub cover_url: Option<String>,
    pub isrc: Option<String>,
    #[serde(default)]
    pub is_vip: bool,
    #[serde(default)]
    pub extra: HashMap<String, String>,
}

impl Track {
    pub fn key(&self) -> String {
        format!("{}:{}", self.source, self.id)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UnifiedTrackGroup {
    pub fingerprint: String,
    pub primary: Track,
    pub alternatives: Vec<Track>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct StreamSource {
    pub url: String,
    #[serde(default)]
    pub backup_urls: Vec<String>,
    #[serde(default)]
    pub headers: HashMap<String, String>,
    #[serde(default)]
    pub quality: Quality,
    #[serde(default = "default_ext")]
    pub ext: String,
    /// Optional hex-encoded AES-128-CTR/CBC key for encrypted platform streams (e.g., Qishui/Soda).
    pub aes_key_hex: Option<String>,
    pub resolved_from: String,
    #[serde(default = "default_cacheable")]
    pub cacheable: bool,
}

fn default_cacheable() -> bool {
    true
}

fn default_ext() -> String {
    "mp3".to_string()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct LyricBundle {
    pub lrc: String,
    pub trans_lrc: Option<String>,
    pub roma_lrc: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Playlist {
    pub id: String,
    pub source: String,
    pub name: String,
    pub description: Option<String>,
    pub cover_url: Option<String>,
    pub creator: Option<String>,
    pub track_count: usize,
    #[serde(default)]
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TopList {
    pub id: String,
    pub source: String,
    pub name: String,
    pub cover_url: Option<String>,
    pub update_frequency: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QrLoginSession {
    pub source: String,
    pub key: String,
    pub qr_url: String,
    pub qr_image_base64: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum QrLoginPoll {
    Waiting,
    Scanned,
    Authorized {
        #[serde(skip_serializing)]
        cookie: String,
        nickname: Option<String>,
    },
    Expired {
        message: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CachedEntry {
    pub track_key: String,
    pub track: Track,
    pub file_path: String,
    pub ext: String,
    pub size_bytes: u64,
    pub lrc: Option<String>,
    pub trans_lrc: Option<String>,
    pub pinned: bool,
    #[serde(default)]
    pub downloaded: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlayMode {
    #[default]
    List,
    Single,
    Shuffle,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
pub struct OutputFormat {
    pub rate: u32,
    pub channels: u16,
    pub sample: String,
}

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OutputStatus {
    pub active: Option<String>,
    pub format: Option<OutputFormat>,
    pub buffer_frames: Option<u32>,
    pub exclusive: bool,
    pub bit_perfect: bool,
    pub dsd_driver: Option<String>,
    pub using_fallback: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Normalization {
    #[default]
    Off,
    Estimate,
    Track,
    Album,
}

#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct GainStatus {
    pub mode: Normalization,
    pub db: f32,
    pub limited: bool,
    pub missing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PlayerStatus {
    pub current_track: Option<Track>,
    pub active_source: Option<String>,
    pub playing: bool,
    pub position_sec: f64,
    pub duration_sec: f64,
    pub volume: f32,
    pub cached_offline: bool,
    #[serde(default)]
    pub loading: bool,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub pending_track: Option<Track>,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub pending_seek_sec: Option<f64>,
    pub quality: Option<Quality>,
    pub format: Option<String>,
    pub bitrate_kbps: Option<u32>,
    pub sample_rate_hz: Option<u32>,
    pub bit_depth: Option<u8>,
    #[serde(skip_deserializing)]
    pub channels: Option<u16>,
    #[serde(skip_deserializing)]
    pub decoded_rate_hz: Option<u32>,
    #[serde(skip_deserializing)]
    pub gain: GainStatus,
    #[serde(skip_deserializing, skip_serializing_if = "Option::is_none")]
    pub loop_range: Option<[f64; 2]>,
    #[serde(skip_deserializing)]
    pub output: OutputStatus,
    #[serde(skip_deserializing)]
    pub direct: bool,
    #[serde(default)]
    pub play_mode: PlayMode,
    /// None disables sleep; zero means stop after the current track.
    #[serde(default)]
    pub sleep_remaining_sec: Option<u32>,
    pub queue: Vec<Track>,
    pub queue_index: usize,
}

pub const ONLINE_SOURCES: &[&str] = &[
    "netease", "qq", "kuwo", "kugou", "migu", "qishui", "bilibili", "qianqian",
    "fivesing", "joox", "jamendo", "audius", "ccmixter", "apple", "spotify", "deezer",
    "streetvoice", "moov", "bodian", "jiosaavn", "suno", "tidal", "qobuz", "soundcloud", "youtube",
    "fma", "opengameart", "wikimedia", "ximalaya", "itunes", "lizhi", "qingting", "lrts",
    "gdstudio", "myfreemp3", "fangpi", "gequbao", "gequke", "gequhai", "fivesong", "heishan",
    "sgogo", "xmfwav", "kkws", "yinyuedao", "leedodo", "buguyy", "yinyueku", "htqyy", "xiageba",
];

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    First,
    #[default]
    Normal,
    Last,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct SourceSettings {
    pub priority: Priority,
    pub quality: Option<Quality>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AppConfig {
    #[serde(default)]
    pub cache_dir: String,
    #[serde(default = "external_service")]
    pub alist_mode: String,
    #[serde(default)]
    pub alist_dir: String,
    pub alist_url: String,
    pub alist_token: String,
    pub alist_root_path: String,
    pub local_dirs: Vec<String>,
    pub max_cache_gb: u64,
    pub preferred_quality: Quality,
    #[serde(default)]
    pub source_settings: HashMap<String, SourceSettings>,
    #[serde(default)]
    pub online_first: bool,
    #[serde(default)]
    pub prefer_mp3: bool,
    pub llm_base_url: String,
    pub llm_api_key: String,
    pub llm_model: String,
}

fn external_service() -> String {
    "external".into()
}
