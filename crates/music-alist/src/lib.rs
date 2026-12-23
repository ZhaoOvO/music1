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

const AUDIO_EXTS: &[&str] = &["flac", "mp3", "m4a", "aac", "ogg", "wav", "alac"];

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

        let quality = if matches!(ext.as_str(), "flac" | "wav" | "alac") {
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

    /// Scans local disk folders using pure-Rust `lofty` tag parser (no external FFmpeg needed).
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_local_scan_replaces_only_local_rows_and_incomplete_scans_keep_them() {
        use std::fs;
        let root = std::env::temp_dir().join(format!("music1-local-scan-{}", std::process::id()));
        let a = root.join("a");
        let b = root.join("b");
        fs::create_dir(&root).unwrap();
        fs::create_dir(&a).unwrap();
        fs::create_dir(&b).unwrap();
        fs::write(a.join("old.mp3"), []).unwrap();
        fs::write(a.join("deleted.flac"), []).unwrap();
        fs::write(b.join("removed.mp3"), []).unwrap();
        let db = Arc::new(Storage::open_in_memory().unwrap());
        let connector = AlistConnector::new(db.clone());
        let mut cfg = db.get_config().unwrap();
        cfg.local_dirs = vec![a.to_str().unwrap().into(), b.to_str().unwrap().into()];
        db.save_config(&cfg).unwrap();
        db.upsert_indexed_tracks("alist", &[Track {
            extra: [("path".into(), "/cloud".into())].into(),
            ..Default::default()
        }]).unwrap();
        assert_eq!(connector.scan_local_dirs(&cfg.local_dirs).unwrap(), 3);
        fs::rename(a.join("old.mp3"), a.join("new.mp3")).unwrap();
        fs::remove_file(a.join("deleted.flac")).unwrap();
        fs::remove_dir_all(&b).unwrap();
        assert!(connector.scan_local_dirs(&cfg.local_dirs).is_err());
        assert_eq!(db.search_indexed_tracks("old.mp3", 1).unwrap().len(), 1);
        cfg.local_dirs.pop();
        db.save_config(&cfg).unwrap();
        let deep = a.join("1/2/3/4/5/6/7");
        fs::create_dir_all(&deep).unwrap();
        assert!(connector.scan_local_dirs(&cfg.local_dirs).is_err());
        assert_eq!(db.search_indexed_tracks("deleted.flac", 1).unwrap().len(), 1);
        fs::remove_dir_all(a.join("1")).unwrap();
        assert_eq!(connector.scan_local_dirs(&cfg.local_dirs).unwrap(), 1);
        assert!(db.is_local_indexed(a.join("new.mp3").to_str().unwrap()).unwrap());
        assert_eq!(db.search_indexed_tracks("", 10).unwrap().len(), 2);
        cfg.local_dirs.clear();
        db.save_config(&cfg).unwrap();
        assert_eq!(connector.scan_local_dirs(&cfg.local_dirs).unwrap(), 0);
        let remaining = db.search_indexed_tracks("", 10).unwrap();
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, "/cloud");
        fs::remove_dir_all(root).unwrap();
    }

    #[tokio::test]
    async fn stream_resolution_checks_http_and_alist_status_before_using_links() {
        use std::io::{BufRead, BufReader, Read, Write};
        use std::net::TcpListener;

        let connector = AlistConnector::new(Arc::new(Storage::open_in_memory().unwrap()));
        let track = Track { id: "/song.flac".into(), ..Default::default() };
        for (http, code) in [(401, 0), (403, 0), (200, 401), (200, 403), (502, 200), (200, 500)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let base = format!("http://{}", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                let mut request = BufReader::new(&socket);
                let mut len = 0;
                for line in request.by_ref().lines() {
                    let line = line.unwrap();
                    if line.is_empty() { break; }
                    if let Some(n) = line.to_ascii_lowercase().strip_prefix("content-length: ") {
                        len = n.parse().unwrap();
                    }
                }
                request.read_exact(&mut vec![0; len]).unwrap();
                let body = if code == 0 { "Forbidden".into() } else {
                    serde_json::json!({"code": code, "data": {"raw_url":"https://example.invalid/song"}}).to_string()
                };
                write!(socket, "HTTP/1.1 {http} Status\r\nConnection: close\r\n\r\n{body}").unwrap();
            });
            let error = connector.resolve_alist_stream(&base, "", &track).await.unwrap_err();
            server.join().unwrap();
            match (http, code) {
                (502, _) => assert!(matches!(error, AlistError::Http(e) if e.status().unwrap().as_u16() == 502)),
                (_, 500) => assert!(matches!(error, AlistError::Api(text) if text.contains("500"))),
                _ => assert!(matches!(error, AlistError::Service(text) if text.contains("访问令牌"))),
            }
        }
    }

    #[test]
    fn paging_counts_non_audio_and_handles_deep_cloud_paths() {
        let path = folder_path("/音乐/", "/音乐/1/2/3/4/5/6/7/专辑").unwrap();
        for invalid in ["/音乐2", "/音乐/../私密", "/音乐/./其他", "/音乐/a\\b"] {
            assert!(folder_path("/音乐", invalid).is_err());
        }
        assert_eq!(folder_path("/", "").unwrap(), "/");
        let files = (0..100).map(|i| AlistEntry {
            name: format!("目录{i}"), size: 0, is_dir: true,
        }).collect();
        let first = AlistListData { total: Some(10001), content: Some(files) }.into_page(path.clone(), 100).unwrap();
        assert!(first.has_more && first.tracks.is_empty());
        assert_eq!(first.folders[99], format!("{path}/目录99"));
        let last = AlistListData { total: Some(10001), content: Some(vec![
            AlistEntry { name: "歌手 - 曲名.FLAC".into(), size: 1 << 34, is_dir: false }
        ]) }.into_page(path.clone(), 101).unwrap();
        assert!(!last.has_more);
        assert_eq!(last.tracks[0].album, "专辑");
        assert_eq!(last.tracks[0].extra["path"], format!("{path}/歌手 - 曲名.FLAC"));
        assert_eq!(last.tracks[0].extra["size_bytes"], "17179869184");
        assert!(AlistListData { total: None, content: None }.into_page(path.clone(), 1).is_err());
        assert!(AlistListData { total: Some(0), content: None }.into_page(path.clone(), 1).is_ok());
        for total in [0, 101] {
            assert!(AlistListData { total: Some(total), content: Some(vec![]) }.into_page(path.clone(), 2).is_err());
        }
        assert!(AlistListData { total: Some(101), content: None }.into_page(path, 2).is_err());
    }

    #[test]
    fn restricted_directories_report_auth_instead_of_an_empty_library() {
        for code in [401, 403] {
            let response = AlistEnvelope::<AlistListData> {
                code,
                message: "Guest user is disabled".into(),
                data: None,
            };
            assert!(
                matches!(response.into_data(), Err(AlistError::Service(text)) if text.contains("访问令牌"))
            );
        }
    }

    #[test]
    fn parses_messy_cloud_drive_filenames() {
        let (artist, title) = parse_filename_metadata("[Hi-Res][24bit] 03. 周杰伦 - 晴天.flac");
        assert_eq!(artist, "周杰伦");
        assert_eq!(title, "晴天");
    }
}
