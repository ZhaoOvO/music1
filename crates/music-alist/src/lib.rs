use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::Accessor;
use music_model::{AppConfig, Quality, StreamSource, Track};
use music_storage::Storage;
use reqwest::Client;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

mod service;

#[derive(Debug, thiserror::Error)]
pub enum AlistError {
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("storage error: {0}")]
    Storage(#[from] music_storage::StorageError),
    #[error("{0}")]
    Api(String),
    #[error("{0}")]
    Service(String),
}

pub type Result<T> = std::result::Result<T, AlistError>;

pub const AUDIO_EXTS: &[&str] = &[
    "flac", "ape", "wv", "wav", "wave", "w64", "aif", "aiff", "aifc", "alac", "tta", "dsf", "dff",
    "mp3", "mp2", "mp1", "mpa", "m4a", "m4b", "aac", "adts", "ogg", "oga", "opus", "spx", "wma",
    "mpc", "mka", "webm", "caf", "au", "snd", "ac3", "eac3", "ec3", "dts", "dtshd", "amr", "awb",
];

#[derive(Deserialize)]
struct AlistEnvelope<T> {
    code: i32,
    #[serde(default)]
    message: String,
    data: Option<T>,
}

impl<T> AlistEnvelope<T> {
    fn into_data(self) -> Result<Option<T>> {
        match self.code {
            200 => Ok(self.data),
            401 | 403 => Err(denied(self.code)),
            code => Err(AlistError::Api(format!("Alist 返回错误（{code}）：{}", self.message))),
        }
    }
}

fn denied(code: i32) -> AlistError {
    AlistError::Service(format!(
        "已连接 Alist，但没有访问权限（{code}）。请在「本地与网盘」填写有效的访问令牌，并确认目录权限。"
    ))
}

async fn api_data<T: serde::de::DeserializeOwned>(
    mut req: reqwest::RequestBuilder,
    token: &str,
) -> Result<Option<T>> {
    if !token.trim().is_empty() {
        req = req.header("Authorization", token.trim());
    }
    let response = req.send().await?;
    let status = response.status();
    if matches!(status.as_u16(), 401 | 403) {
        return Err(denied(status.as_u16().into()));
    }
    let response = response.error_for_status()?;
    if !status.is_success() {
        return Err(AlistError::Api(format!("Alist HTTP 错误：{status}")));
    }
    response.json::<AlistEnvelope<T>>().await?.into_data()
}

#[derive(Deserialize)]
struct AlistListData {
    content: Option<Vec<AlistEntry>>,
    total: Option<u64>,
}

const PAGE_SIZE: u64 = 100;

#[derive(serde::Serialize)]
pub struct FolderPage {
    pub path: String,
    pub folders: Vec<String>,
    pub tracks: Vec<Track>,
    pub has_more: bool,
}

fn folder_path(root: &str, path: &str) -> Result<String> {
    let root = root.trim().trim_matches('/');
    let path = if path.is_empty() { root } else { path.trim_matches('/') };
    if (!root.is_empty() && path != root && !path.strip_prefix(root).is_some_and(|tail| tail.starts_with('/')))
        || path.contains(['\\', '\0'])
        || (!path.is_empty() && path.split('/').any(|s| matches!(s, "" | "." | "..")))
    {
        return Err(AlistError::Api("网盘路径不在所选音乐目录中".into()));
    }
    Ok(format!("/{path}"))
}

impl AlistListData {
    fn into_page(self, path: String, page: u32) -> Result<FolderPage> {
        if self.content.is_none() && self.total != Some(0) {
            return Err(AlistError::Api("网盘未返回目录内容，请刷新后重试".into()));
        }
        let entries = self.content.unwrap_or_default();
        let offset = (u64::from(page) - 1) * PAGE_SIZE;
        let len = entries.len() as u64;
        if len > PAGE_SIZE || self.total.is_some_and(|total| {
            offset + len > total || (len < PAGE_SIZE && offset + len < total)
        }) {
            return Err(AlistError::Api("网盘返回的分页不完整，请刷新目录后重试".into()));
        }
        let has_more = self.total.map_or(len == PAGE_SIZE, |total| offset + len < total);
        let mut folders = Vec::new();
        let mut tracks = Vec::new();
        let album = path.rsplit('/').next().unwrap_or_default();
        for entry in entries {
            if matches!(entry.name.as_str(), "" | "." | "..") || entry.name.contains(['/', '\\', '\0']) {
                return Err(AlistError::Api("网盘返回了无效的文件名".into()));
            }
            let full_path = || format!("{}/{}", path.trim_end_matches('/'), entry.name);
            if entry.is_dir {
                folders.push(full_path());
            } else if let Some(ext) = audio_ext(&entry.name) {
                let (artist, title) = parse_filename_metadata(&entry.name);
                let id = full_path();
                tracks.push(Track {
                    extra: HashMap::from([
                        ("path".into(), id.clone()),
                        ("ext".into(), ext),
                        ("size_bytes".into(), entry.size.to_string()),
                    ]),
                    id, source: "alist".into(), title, artist, album: album.into(),
                    ..Default::default()
                });
            }
        }
        Ok(FolderPage { path, folders, tracks, has_more })
    }
}

#[derive(Deserialize)]
struct AlistEntry {
    name: String,
    size: u64,
    is_dir: bool,
}

#[derive(Deserialize)]
struct AlistGetData {
    raw_url: Option<String>,
    sign: Option<String>,
}

#[derive(Clone)]
pub struct AlistConnector {
    client: Client,
    storage: Arc<Storage>,
    service: Arc<service::Service>,
}

impl AlistConnector {
    pub fn new(storage: Arc<Storage>) -> Self {
        let client = music_storage::network::client()
            .timeout(Duration::from_secs(15))
            .build()
            .expect("初始化 Alist 网络连接失败");
        Self {
            client,
            storage,
            service: Arc::default(),
        }
    }

    pub async fn list_folder(&self, cfg: &AppConfig, path: &str, page: u32) -> Result<FolderPage> {
        let base = cfg.alist_url.trim().trim_end_matches('/');
        if base.is_empty() || page == 0 {
            return Err(AlistError::Api("请填写 Alist 地址并从第一页开始浏览".into()));
        }
        let path = folder_path(&cfg.alist_root_path, path)?;
        let client = self.api_client(base).await?;
        let req = client.post(format!("{base}/api/fs/list")).json(&serde_json::json!({
            "path": path, "password": "", "page": page, "per_page": PAGE_SIZE, "refresh": false
        }));
        api_data::<AlistListData>(req, &cfg.alist_token).await?
            .ok_or_else(|| AlistError::Api("网盘未返回目录数据".into()))?
            .into_page(path, page)
    }

    /// Resolves Alist cloud file direct link and injects required cloud-drive headers
    /// (Baidu PCS / Quark / Aliyun Drive specific User-Agent and Referer).
    pub async fn resolve_alist_stream(
        &self,
        base_url: &str,
        token: &str,
        track: &Track,
    ) -> Result<StreamSource> {
        let base = base_url.trim().trim_end_matches('/');
        let client = self.api_client(base).await?;
        let cfg = self.storage.get_config()?;
        let path = folder_path(&cfg.alist_root_path, track.extra.get("path").unwrap_or(&track.id))?;
        let ext = track
            .extra
            .get("ext")
            .cloned()
            .or_else(|| audio_ext(&path))
            .unwrap_or_else(|| "flac".to_string());

        let req = client
            .post(format!("{base}/api/fs/get"))
            .json(&serde_json::json!({
                "path": path,
                "password": ""
            }));
        let data = api_data::<AlistGetData>(req, token).await?
            .ok_or_else(|| AlistError::Api("Alist 未返回直链数据".to_string()))?;

        let url = match data.raw_url.filter(|u| !u.is_empty()) {
            Some(u) => u,
            None => {
                let mut url = reqwest::Url::parse(&format!("{base}/d"))
                    .map_err(|_| AlistError::Api("Alist 地址无效".into()))?;
                url.path_segments_mut().map_err(|_| AlistError::Api("Alist 地址无效".into()))?
                    .extend(path.trim_start_matches('/').split('/'));
                if let Some(sign) = data.sign.filter(|s| !s.is_empty()) {
                    url.query_pairs_mut().append_pair("sign", &sign);
                }
                url.to_string()
            }
        };

        let mut headers = HashMap::new();
        let lower_url = url.to_ascii_lowercase();
        if lower_url.contains("baidupcs.com") || lower_url.contains("baidu.com") {
            headers.insert("User-Agent".to_string(), "pan.baidu.com".to_string());
        } else if lower_url.contains("quark.cn") {
            headers.insert("Referer".to_string(), "https://pan.quark.cn/".to_string());
            headers.insert(
                "User-Agent".to_string(),
                "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 Chrome/131.0.0.0 Safari/537.36".to_string(),
            );
        } else if lower_url.contains("aliyundrive") || lower_url.contains("alipan") {
            headers.insert(
                "Referer".to_string(),
                "https://www.aliyundrive.com/".to_string(),
            );
        }

        let quality = if matches!(ext.as_str(), "dsf" | "dff") {
            Quality::HiRes
        } else if matches!(ext.as_str(), "flac" | "ape" | "wv" | "wav" | "wave" | "w64" | "aif" | "aiff" | "aifc" | "alac" | "tta") {
            Quality::Lossless
        } else {
            Quality::High
        };

        Ok(StreamSource {
            url,
            backup_urls: Vec::new(),
            headers,
            quality,
            ext,
            aes_key_hex: None,
            resolved_from: "alist".to_string(),
            cacheable: true,
        })
    }

    pub fn scan_local_dirs(&self, dirs: &[String]) -> Result<usize> {
        let mut collected = Vec::new();
        for d in dirs {
            walk_local_dir(Path::new(d), 0, &mut collected)
                .map_err(|e| AlistError::Service(format!("本地音乐扫描未完成（{d}）：{e}。已保留原索引。")))?;
        }
        Ok(self.storage.replace_local_index(dirs, &collected)?)
    }
}

fn walk_local_dir(dir: &Path, depth: usize, out: &mut Vec<Track>) -> std::io::Result<()> {
    if depth > 6 {
        return Err(std::io::Error::other("子目录超过 6 层，请选择更具体的音乐目录"));
    }
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let metadata = path.metadata()?;
        if metadata.is_dir() {
            walk_local_dir(&path, depth + 1, out)?;
            continue;
        }
        let name = path.file_name().and_then(|s| s.to_str())
            .ok_or_else(|| std::io::Error::other("文件名无法转换为文本"))?;
        let Some(ext) = audio_ext(name) else {
            continue;
        };
        if out.len() >= 20_000 {
            return Err(std::io::Error::other("歌曲超过 20,000 首，请缩小扫描范围"));
        }

        let (mut artist, mut title) = parse_filename_metadata(name);
        let mut album = dir
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_string();
        let mut duration_sec = 0u32;

        if let Ok(tagged) = Probe::open(&path).and_then(|p| p.read()) {
            duration_sec = tagged.properties().duration().as_secs() as u32;
            if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
                if let Some(t) = tag.title().filter(|s| !s.trim().is_empty()) {
                    title = t.into_owned();
                }
                if let Some(a) = tag.artist().filter(|s| !s.trim().is_empty()) {
                    artist = a.into_owned();
                }
                if let Some(al) = tag.album().filter(|s| !s.trim().is_empty()) {
                    album = al.into_owned();
                }
            }
        } else if let Ok(audio) = karbon_audio::metadata::read_metadata(&path) {
            let props = audio.properties;
            duration_sec = props.duration().unwrap_or_default().as_secs() as u32;
            if props.frames.is_none() && props.sample_rate > 0 {
                use karbon_audio::prelude::{open_audio_decoder, AudioCodec};
                if matches!(props.codec, AudioCodec::Ac3 | AudioCodec::Eac3 | AudioCodec::Dts) {
                    let rate = u64::from(props.sample_rate);
                    if let Ok(frames) = open_audio_decoder(&path, Default::default())
                        .and_then(|mut d| d.seek(rate * u64::from(u32::MAX)))
                    {
                        duration_sec = (frames / rate) as u32;
                    }
                }
            }
            for (value, field) in [
                (audio.tags.title(), &mut title),
                (audio.tags.artist(), &mut artist),
                (audio.tags.album(), &mut album),
            ] {
                if let Some(text) = value.filter(|s| !s.trim().is_empty()) {
                    text.clone_into(field);
                }
            }
        }

        let size_bytes = metadata.len();
        let full = path.to_string_lossy().into_owned();
        let mut extra = HashMap::new();
        extra.insert("path".to_string(), full.clone());
        extra.insert("ext".to_string(), ext);
        extra.insert("size_bytes".to_string(), size_bytes.to_string());

        out.push(Track {
            id: full,
            source: "local".to_string(),
            title,
            artist,
            album,
            duration_sec,
            cover_url: None,
            isrc: None,
            is_vip: false,
            extra,
        });
    }
    Ok(())
}

fn audio_ext(filename: &str) -> Option<String> {
    let ext = Path::new(filename)
        .extension()
        .and_then(|s| s.to_str())?
        .to_ascii_lowercase();
    AUDIO_EXTS.contains(&ext.as_str()).then_some(ext)
}

/// Cleans messy cloud-drive audio filenames without reading file tags, e.g.:
/// `[Hi-Res][24bit] 03. 周杰伦 - 晴天 (母带版).flac` -> `("周杰伦", "晴天 (母带版)")`
pub fn parse_filename_metadata(filename: &str) -> (String, String) {
    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename);

    // Strip leading bracket tags like [Hi-Res][FLAC][24bit-96kHz]
    let mut s = stem.trim();
    while let Some(rest) = s.strip_prefix('[') {
        if let Some(idx) = rest.find(']') {
            s = rest[idx + 1..].trim();
        } else {
            break;
        }
    }
    // Strip leading track numbers like "01. ", "03 - ", "Track 04_"
    let trimmed_num = s
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start_matches(['.', '-', '_', ' ']);
    if !trimmed_num.is_empty() && trimmed_num.len() < s.len() {
        s = trimmed_num;
    }

    if let Some((left, right)) = s.split_once(" - ").or_else(|| s.split_once('-')) {
        let artist = left.trim();
        let title = right.trim();
        if !artist.is_empty() && !title.is_empty() {
            return (artist.to_string(), title.to_string());
        }
    }
    ("未知歌手".to_string(), s.to_string())
}
