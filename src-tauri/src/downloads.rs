use super::{Aggregator, AppState, CmdResult, Track};
use lofty::{
    config::{ParseOptions, WriteOptions},
    file::{AudioFile, FileType},
    id3::v2::{FrameId, TextInformationFrame},
    mpeg::MpegFile,
    probe::Probe,
    tag::{Accessor, TagExt},
    TextEncoding,
};
use music_model::CachedEntry;
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File},
    io::{self, BufReader, Seek, Write},
    path::{Path, PathBuf},
    time::Duration,
};
use tauri::State;
use tempfile::NamedTempFile;

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Grouping {
    #[default]
    Flat,
    Artist,
    Album,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Naming {
    Title,
    #[default]
    ArtistTitle,
    TitleArtist,
}

#[derive(Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum TagMode {
    #[default]
    Original,
    Ape,
    Id3v1,
    Id3v2,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct DownloadSettings {
    dir: String,
    grouping: Grouping,
    naming: Naming,
    lyrics: bool,
    cover: bool,
    tags: TagMode,
    latin1: bool,
}

const KEY: &str = "download_settings";

fn settings(agg: &Aggregator) -> CmdResult<DownloadSettings> {
    Ok(agg.storage.setting::<DownloadSettings>(KEY).map_err(|e| e.to_string())?.unwrap_or_default())
}

#[tauri::command]
pub fn get_download_settings(state: State<'_, AppState>) -> CmdResult<DownloadSettings> {
    settings(&state.agg)
}

#[tauri::command]
pub fn save_download_settings(state: State<'_, AppState>, settings: DownloadSettings) -> CmdResult<()> {
    if !settings.dir.is_empty() {
        let dir = Path::new(&settings.dir);
        if !dir.is_absolute() || !dir.is_dir() {
            return Err("请选择可用的下载文件夹".into());
        }
        let dir = dir.canonicalize().map_err(|e| e.to_string())?;
        let cfg = state.agg.storage.get_config().map_err(|e| e.to_string())?;
        if Path::new(&cfg.cache_dir).canonicalize().is_ok_and(|cache| dir.starts_with(cache)) {
            return Err("请选择缓存目录以外的文件夹".into());
        }
    }
    state.agg.storage.save_setting(KEY, &settings).map_err(|e| e.to_string())
}

// Metadata is provider-controlled. Keep each component within Windows and UTF-8 volume limits.
fn component(value: &str, fallback: &str) -> String {
    let mut s = String::new();
    for c in value.trim().chars() {
        if s.len() + c.len_utf8() > 220 {
            break;
        }
        s.push(if c.is_control() || "<>:\"/\\|?*".contains(c) { '_' } else { c });
    }
    s.truncate(s.trim_end_matches([' ', '.']).len());
    if s.is_empty() {
        return fallback.into();
    }
    let first = s.split('.').next().unwrap().trim_end().to_ascii_uppercase();
    let device = first.strip_prefix("COM").or_else(|| first.strip_prefix("LPT"));
    if matches!(first.as_str(), "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$")
        || device.is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n))
    {
        s.insert(0, '_');
    }
    s
}

fn destination(options: &DownloadSettings, track: &Track) -> io::Result<(PathBuf, String)> {
    let root = Path::new(&options.dir).canonicalize()?;
    let child = match options.grouping {
        Grouping::Flat => None,
        Grouping::Artist => Some(component(&track.artist, "未知歌手")),
        Grouping::Album => Some(component(&track.album, "未知专辑")),
    };
    let dir = if let Some(child) = child {
        let path = root.join(child);
        if !path.try_exists()? {
            fs::create_dir(&path)?;
        }
        if !path.symlink_metadata()?.is_dir() || path.canonicalize()?.parent() != Some(root.as_path()) {
            return Err(io::Error::other("分类目录不能指向其他位置"));
        }
        path
    } else {
        root
    };
    let title = component(&track.title, "未知歌曲");
    let artist = track.artist.trim();
    let stem = match options.naming {
        Naming::ArtistTitle if !artist.is_empty() => component(&format!("{artist} - {title}"), "未知歌曲"),
        Naming::TitleArtist if !artist.is_empty() => component(&format!("{title} - {artist}"), "未知歌曲"),
        _ => title,
    };
    Ok((dir, stem))
}

fn audio_ext(file: &mut File, hint: &str) -> io::Result<&'static str> {
    let kind = Probe::new(BufReader::new(&mut *file)).guess_file_type()?.file_type();
    file.rewind()?;
    Ok(match kind.or_else(|| FileType::from_ext(hint)) {
        Some(FileType::Mpeg) => "mp3",
        Some(FileType::Mp4) => "m4a",
        Some(FileType::Aac) => "aac",
        Some(FileType::Flac) => "flac",
        Some(FileType::Vorbis) => "ogg",
        Some(FileType::Opus) => "opus",
        Some(FileType::Wav) => "wav",
        Some(FileType::Aiff) => "aiff",
        Some(FileType::Ape) => "ape",
        Some(FileType::WavPack) => "wv",
        Some(FileType::Mpc) => "mpc",
        Some(FileType::Speex) => "spx",
        _ if hint == "webm" => "webm",
        _ => return Err(io::Error::other("无法识别音频格式")),
    })
}

fn write_tags(file: &mut File, options: &DownloadSettings, track: &Track) -> lofty::error::Result<()> {
    file.rewind()?;
    let mut mp3 = MpegFile::read_from(&mut BufReader::new(&mut *file), ParseOptions::new().read_properties(false))?;
    file.rewind()?;
    let write = WriteOptions::default();
    let fill = |tag: &mut dyn Accessor| {
        if !track.title.is_empty() { tag.set_title(track.title.clone()); }
        if !track.artist.is_empty() { tag.set_artist(track.artist.clone()); }
        if !track.album.is_empty() { tag.set_album(track.album.clone()); }
    };
    match options.tags {
        TagMode::Original => Ok(()),
        TagMode::Ape => {
            let mut tag = mp3.remove_ape().unwrap_or_default();
            fill(&mut tag);
            tag.save_to(file, write)
        }
        TagMode::Id3v1 => {
            let mut tag = mp3.remove_id3v1().unwrap_or_default();
            fill(&mut tag);
            tag.save_to(file, write)
        }
        TagMode::Id3v2 => {
            let mut tag = mp3.remove_id3v2().unwrap_or_default();
            for (id, value) in [("TIT2", &track.title), ("TPE1", &track.artist), ("TALB", &track.album)] {
                if value.is_empty() { continue; }
                let encoding = if options.latin1 && value.chars().all(|c| c <= '\u{ff}') {
                    TextEncoding::Latin1
                } else {
                    TextEncoding::UTF16
                };
                tag.insert(TextInformationFrame::new(FrameId::new(id)?, encoding, value.clone()).into());
            }
            tag.save_to(file, WriteOptions::new().use_id3v23(true))
        }
    }
}

async fn cover(url: Option<&str>) -> Option<(&'static str, Vec<u8>)> {
    const LIMIT: usize = 10 * 1024 * 1024;
    let url = reqwest::Url::parse(url?).ok()?;
    if !matches!(url.scheme(), "https" | "http") || !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let mut response = music_storage::network::client().timeout(Duration::from_secs(10)).build().ok()?
        .get(url).send().await.ok()?.error_for_status().ok()?;
    if response.content_length().is_some_and(|n| n > LIMIT as u64) { return None; }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.ok()? {
        if bytes.len() + chunk.len() > LIMIT { return None; }
        bytes.extend_from_slice(&chunk);
    }
    let ext = match bytes.as_slice() {
        [0xff, 0xd8, 0xff, ..] => "jpg",
        b if b.starts_with(b"\x89PNG\r\n\x1a\n") => "png",
        b if b.starts_with(b"RIFF") && b.get(8..12) == Some(b"WEBP") => "webp",
        b if b.starts_with(b"GIF87a") || b.starts_with(b"GIF89a") => "gif",
        _ => return None,
    };
    Some((ext, bytes))
}

async fn lyrics(agg: &Aggregator, track: &Track) -> Option<String> {
    let bound = agg.storage.setting::<String>(&format!("lrc:{}", track.key())).ok().flatten();
    if let Some(text) = bound.filter(|s| !s.trim().is_empty()) { return Some(text); }
    let bundle = tokio::time::timeout(Duration::from_secs(5), agg.get_lyrics(track)).await.ok()?;
    (!bundle.lrc.trim().is_empty()).then_some(bundle.lrc)
}

fn sidecar(path: &Path, ext: &str, content: &[u8]) -> io::Result<()> {
    let mut temp = NamedTempFile::new_in(path.parent().unwrap())?;
    temp.write_all(content)?;
    temp.persist_noclobber(path.with_extension(ext))?;
    Ok(())
}

fn save_copy(options: DownloadSettings, entry: CachedEntry, lrc: Option<String>, image: Option<(&str, Vec<u8>)>) -> io::Result<Vec<&'static str>> {
    let track = &entry.track;
    let (dir, stem) = destination(&options, track)?;
    let cache = Path::new(&entry.file_path);
    if !cache.symlink_metadata()?.is_file() || cache.parent().is_some_and(|p| p.canonicalize().is_ok_and(|p| dir.starts_with(p))) {
        return Err(io::Error::other("请检查缓存文件并选择独立的下载目录"));
    }
    let mut source = File::open(cache)?;
    let ext = audio_ext(&mut source, &entry.ext)?;
    let mut temp = NamedTempFile::new_in(&dir)?;
    let copy = |source: &mut File, temp: &mut NamedTempFile| -> io::Result<()> {
        if io::copy(source, temp)? != entry.size_bytes {
            return Err(io::Error::other("离线文件大小已变更"));
        }
        Ok(())
    };
    copy(&mut source, &mut temp)?;
    let mut warnings = Vec::new();
    if ext == "mp3" && options.tags != TagMode::Original {
        if options.tags == TagMode::Id3v1 && [&track.title, &track.artist, &track.album].iter().any(|v| !v.is_ascii() || v.len() > 30) {
            warnings.push("ID3v1 不支持当前曲目信息，保留原标签");
        } else if write_tags(temp.as_file_mut(), &options, track).is_err() {
            // A failed tag writer may have modified the temporary file. Publish only a pristine copy.
            source.rewind()?;
            temp = NamedTempFile::new_in(&dir)?;
            copy(&mut source, &mut temp)?;
            warnings.push("标签写入失败，保留原标签");
        }
    }
    let mut path = dir.join(format!("{stem}.{ext}"));
    let mut suffix = 2;
    while path.try_exists()? || (options.lyrics && path.with_extension("lrc").try_exists()?)
        || image.as_ref().is_some_and(|(ext, _)| path.with_extension(ext).exists())
    {
        path = dir.join(format!("{stem} ({suffix}).{ext}"));
        suffix += 1;
    }
    temp.persist_noclobber(&path)?;
    if options.lyrics && !lrc.is_some_and(|s| sidecar(&path, "lrc", s.as_bytes()).is_ok()) {
        warnings.push("未能保存歌词");
    }
    if options.cover && !image.is_some_and(|(ext, data)| sidecar(&path, ext, &data).is_ok()) {
        warnings.push("未能保存专辑图片");
    }
    Ok(warnings)
}

async fn export_copy(agg: &Aggregator, track: &Track) -> CmdResult<Vec<&'static str>> {
    let options = settings(agg)?;
    if options.dir.is_empty() { return Ok(Vec::new()); }
    let entry = agg.storage.get_offline_cache(&track.key()).map_err(|e| e.to_string())?
        .filter(|entry| entry.downloaded).ok_or("找不到离线文件")?;
    let (lrc, image) = tokio::join!(
        async { if options.lyrics { lyrics(agg, track).await } else { None } },
        async { if options.cover { cover(track.cover_url.as_deref()).await } else { None } }
    );
    tauri::async_runtime::spawn_blocking(move || save_copy(options, entry, lrc, image))
        .await.map_err(|e| e.to_string())?.map_err(|e| e.to_string())
}

pub async fn export(agg: &Aggregator, track: &Track) -> CmdResult<()> {
    let warnings = export_copy(agg, track).await.map_err(|e| format!("export:{e}"))?;
    if warnings.is_empty() { Ok(()) } else { Err(format!("extras:{}", warnings.join("；"))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn provider_names_cannot_escape_or_select_windows_devices() {
        assert_eq!(component(".. ", "未知歌曲"), "未知歌曲");
        assert_eq!(component("..\\D:/demo?. ", ""), ".._D__demo_");
        for name in ["NUL", "con.txt", "PrN .mp3", "lPt¹", "com9", "CONOUT$"] {
            assert_eq!(component(name, ""), format!("_{name}"));
        }
        assert_eq!(component("COM10", ""), "COM10");
        assert_eq!(component(&"曲".repeat(500), "").len(), 219);
    }

    #[test]
    fn exports_keep_cache_and_existing_files_intact_even_if_the_cover_is_missing() {
        let cache = tempfile::tempdir().unwrap();
        let folder = tempfile::tempdir().unwrap();
        let audio = cache.path().join("hashed.mp3");
        let mut frame = [0; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x00]);
        let original = frame.repeat(4);
        fs::write(&audio, &original).unwrap();
        let album = folder.path().join("_AUX");
        fs::create_dir(&album).unwrap();
        fs::write(album.join("歌 - 人.mp3"), "用户音频").unwrap();
        fs::write(album.join("歌 - 人 (2).lrc"), "用户歌词").unwrap();
        let entry = CachedEntry {
            track: Track {
                title: "歌".into(), artist: "人".into(), album: "AUX".into(),
                ..Default::default()
            },
            file_path: audio.to_string_lossy().into_owned(),
            size_bytes: original.len() as u64,
            ext: "mp3".into(),
            track_key: "qq:1".into(),
            downloaded: true,
            pinned: true,
            lrc: None,
            trans_lrc: None,
        };
        let options = DownloadSettings {
            dir: folder.path().to_string_lossy().into_owned(),
            grouping: Grouping::Album,
            naming: Naming::TitleArtist,
            lyrics: true,
            cover: true,
            tags: TagMode::Id3v2,
            latin1: true,
        };
        let warnings = save_copy(options, entry, Some("[00:00]歌词".into()), None).unwrap();
        assert_eq!(warnings, ["未能保存专辑图片"]);
        assert_eq!(fs::read(audio).unwrap(), original);
        assert_eq!(fs::read_to_string(album.join("歌 - 人.mp3")).unwrap(), "用户音频");
        assert_eq!(fs::read_to_string(album.join("歌 - 人 (2).lrc")).unwrap(), "用户歌词");
        assert_eq!(fs::read_to_string(album.join("歌 - 人 (3).lrc")).unwrap(), "[00:00]歌词");
        let file = File::open(album.join("歌 - 人 (3).mp3")).unwrap();
        let mp3 = MpegFile::read_from(&mut BufReader::new(file), ParseOptions::new()).unwrap();
        let tag = mp3.id3v2().unwrap();
        assert_eq!(tag.title().as_deref(), Some("歌"));
        assert_eq!(tag.artist().as_deref(), Some("人"));
        assert_eq!(tag.album().as_deref(), Some("AUX"));
    }
}
