pub mod network;

use music_model::{AppConfig, CachedEntry, LyricBundle, Playlist, Quality, Track};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("歌单名称应为 1 至 80 个字符")]
    InvalidPlaylistName,
    #[error("歌单不存在或不能修改系统歌单")]
    InvalidPlaylist,
    #[error("登录凭据为空或格式不正确，请重新授权")]
    InvalidCredential,
    #[error("请在 QQ 音乐官网完成登录，普通 QQ 登录凭据不能用于音乐授权")]
    InvalidMusicLogin,
    #[error("无法更新系统登录凭据，请检查 Windows 凭据管理器")]
    CredentialStore,
    #[error("音乐目录或网盘设置已更改，请重新扫描")]
    IndexChanged,
}

pub type Result<T> = std::result::Result<T, StorageError>;

pub const ALIST_SCAN_KEY: &str = "alist_scan_v1";

#[cfg(any(windows, target_os = "android"))]
pub const ARTWORK_PREFIX: &str = "http://musicart.localhost/";
#[cfg(not(any(windows, target_os = "android")))]
pub const ARTWORK_PREFIX: &str = "musicart://localhost/";

#[derive(Default)]
pub struct Artwork {
    pub manual: Option<String>,
    pub automatic: Option<String>,
    pub original: Option<String>,
}

pub fn alist_source(cfg: &AppConfig) -> u64 {
    let mut hash = DefaultHasher::new();
    (
        &cfg.alist_mode,
        &cfg.alist_dir,
        &cfg.alist_url,
        &cfg.alist_root_path,
        &cfg.alist_token,
    )
        .hash(&mut hash);
    hash.finish()
}

const KEYRING_SERVICE: &str = match option_env!("MUSIC1_DEV_HOME") {
    Some(dir) if cfg!(debug_assertions) => dir,
    _ => "com.music1.aggregator",
};

pub struct Storage {
    conn: Mutex<Connection>,
    use_os_keyring: bool,
}

fn qq_music_login(cookie: &str) -> bool {
    let mut account = false;
    let mut key = false;
    for pair in cookie.split(';') {
        let Some((name, value)) = pair.trim().split_once('=') else { continue };
        match name {
            "qqmusic_uin" | "uin" | "wxuin" => {
                account |= value.trim_start_matches('o').parse::<u64>().is_ok_and(|v| v > 0);
            }
            "qqmusic_key" | "qm_keyst" | "qqmusic_key_v2" => key |= !value.trim().is_empty(),
            _ => {}
        }
    }
    account && key
}

impl Storage {
    pub fn open_profile(dir: &Path, legacy: &Path) -> Result<Self> {
        std::fs::create_dir_all(dir)?;
        let db = dir.join("music1.db");
        let old = legacy.join("music1.db");
        if !db.try_exists()? && old.try_exists()? {
            // A plain file copy can miss committed playlist edits in the WAL.
            let conn =
                Connection::open_with_flags(old, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
            let tmp = dir.join(format!("migration-{}-{}.db", std::process::id(), now_ts()));
            conn.execute("VACUUM INTO ?1", [tmp.to_string_lossy().as_ref()])?;
            if !db.try_exists()? {
                std::fs::rename(tmp, &db)?;
            } else {
                std::fs::remove_file(tmp)?;
            }
        }
        let plugins = dir.join("plugins");
        let old_plugins = legacy.join("plugins");
        if !plugins.try_exists()? && old_plugins.try_exists()? {
            let tmp = dir.join(format!("plugins-{}-{}", std::process::id(), now_ts()));
            std::fs::create_dir(&tmp)?;
            for file in std::fs::read_dir(old_plugins)? {
                let file = file?;
                if file.file_type()?.is_file() && file.path().extension().is_some_and(|s| s == "js")
                {
                    std::fs::copy(file.path(), tmp.join(file.file_name()))?;
                }
            }
            std::fs::rename(tmp, plugins)?;
        }
        Self::open(db)
    }

    pub fn open(db_path: impl AsRef<Path>) -> Result<Self> {
        if let Some(parent) = db_path.as_ref().parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        let storage = Self {
            conn: Mutex::new(conn),
            use_os_keyring: true,
        };
        storage.init_schema()?;
        Ok(storage)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let storage = Self {
            conn: Mutex::new(conn),
            use_os_keyring: false,
        };
        storage.init_schema()?;
        Ok(storage)
    }

    fn init_schema(&self) -> Result<()> {
        let conn = self.conn.lock().unwrap();
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;

            CREATE TABLE IF NOT EXISTS playlists (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                description TEXT,
                cover_url TEXT,
                created_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS playlist_tracks (
                playlist_id TEXT NOT NULL,
                track_key TEXT NOT NULL,
                position INTEGER NOT NULL,
                track_json TEXT NOT NULL,
                PRIMARY KEY (playlist_id, track_key),
                FOREIGN KEY (playlist_id) REFERENCES playlists(id) ON DELETE CASCADE
            );

            CREATE TABLE IF NOT EXISTS track_bindings (
                primary_key TEXT PRIMARY KEY,
                bound_track_json TEXT NOT NULL,
                updated_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS offline_cache (
                track_key TEXT PRIMARY KEY,
                track_json TEXT NOT NULL,
                file_path TEXT NOT NULL,
                ext TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                lrc TEXT,
                trans_lrc TEXT,
                pinned INTEGER NOT NULL DEFAULT 0, -- bit 0: favorite (legacy), bit 1: download
                last_played_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS alist_tracks (
                path TEXT PRIMARY KEY,
                source_kind TEXT NOT NULL,
                title TEXT NOT NULL,
                artist TEXT NOT NULL,
                album TEXT NOT NULL,
                ext TEXT NOT NULL,
                size_bytes INTEGER NOT NULL,
                duration_sec INTEGER NOT NULL DEFAULT 0,
                cover_url TEXT,
                scraped INTEGER NOT NULL DEFAULT 0,
                scan_id INTEGER NOT NULL DEFAULT 0
            );

            CREATE INDEX IF NOT EXISTS library_order ON alist_tracks(scraped DESC, title, path);
            CREATE INDEX IF NOT EXISTS alist_unscraped ON alist_tracks(path)
                WHERE source_kind = 'alist' AND scraped = 0;

            CREATE TABLE IF NOT EXISTS cache_roots (path TEXT PRIMARY KEY);

            CREATE TABLE IF NOT EXISTS settings (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS artwork_cache (
                track_key TEXT PRIMARY KEY,
                manual TEXT,
                automatic TEXT,
                original TEXT
            );
            CREATE INDEX IF NOT EXISTS manual_artwork ON artwork_cache(manual);
            CREATE INDEX IF NOT EXISTS automatic_artwork ON artwork_cache(automatic);
            ",
        )?;

        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('offline_cache') WHERE name = 'roma_lrc')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            conn.execute("ALTER TABLE offline_cache ADD COLUMN roma_lrc TEXT", [])?;
        }
        if !conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('alist_tracks') WHERE name = 'scan_id')",
            [],
            |row| row.get::<_, bool>(0),
        )? {
            conn.execute("ALTER TABLE alist_tracks ADD COLUMN scan_id INTEGER NOT NULL DEFAULT 0", [])?;
        }
        // Ensure default Favorites playlist always exists
        conn.execute(
            "INSERT OR IGNORE INTO playlists (id, name, description, created_at) VALUES ('favorites', '我喜欢的音乐', '跨平台收藏与永久离线缓存歌单', ?1)",
            params![now_ts()],
        )?;
        Ok(())
    }

    // --- Settings & AppConfig ---

    fn raw_setting(conn: &Connection, key: &str) -> Result<Option<String>> {
        Ok(conn.query_row("SELECT value FROM settings WHERE key = ?1", [key], |r| r.get(0))
            .optional()?)
    }

    pub fn setting<T: serde::de::DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let raw = Self::raw_setting(&self.conn.lock().unwrap(), key)?;
        Ok(raw.map(|s| serde_json::from_str(&s)).transpose()?)
    }

    pub fn save_setting(&self, key: &str, value: &impl serde::Serialize) -> Result<()> {
        let raw = serde_json::to_string(value)?;
        Self::write_setting(&self.conn.lock().unwrap(), key, &raw)
    }

    fn write_setting(conn: &Connection, key: &str, raw: &str) -> Result<()> {
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, raw],
        )?;
        Ok(())
    }

    pub fn get_config(&self) -> Result<AppConfig> {
        Self::config(&self.conn.lock().unwrap())
    }

    fn config(conn: &Connection) -> Result<AppConfig> {
        if let Some(raw) = Self::raw_setting(conn, "app_config")? {
            return Ok(serde_json::from_str(&raw)?);
        }
        Ok(AppConfig {
            cache_dir: String::new(),
            alist_mode: "external".into(),
            alist_dir: String::new(),
            alist_url: String::new(),
            alist_token: String::new(),
            alist_root_path: "/".to_string(),
            local_dirs: Vec::new(),
            max_cache_gb: 15,
            preferred_quality: Quality::Lossless,
            source_settings: Default::default(),
            online_first: false,
            prefer_mp3: false,
            llm_base_url: "https://api.openai.com/v1".to_string(),
            llm_api_key: String::new(),
            llm_model: "gpt-4o-mini".to_string(),
        })
    }

    pub fn save_config(&self, cfg: &AppConfig) -> Result<()> {
        self.update_config(|saved| saved.clone_from(cfg))
    }

    // Merge under the same lock: a delayed cache probe must not restore an old cloud root.
    pub fn update_config(&self, update: impl FnOnce(&mut AppConfig)) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let mut cfg = Self::config(&tx)?;
        let old_url = cfg.alist_url.clone();
        let old_root = cfg.alist_root_path.clone();
        let old_dir = cfg.alist_dir.clone();
        update(&mut cfg);
        let raw = serde_json::to_string(&cfg)?;
        if old_url.trim().trim_end_matches('/') != cfg.alist_url.trim().trim_end_matches('/')
            || old_root.trim().trim_matches('/') != cfg.alist_root_path.trim().trim_matches('/')
            || (cfg.alist_mode != "external" && old_dir.trim() != cfg.alist_dir.trim())
        {
            tx.execute("DELETE FROM alist_tracks WHERE source_kind = 'alist'", [])?;
            tx.execute("DELETE FROM artwork_cache WHERE track_key GLOB 'alist:*'", [])?;
            tx.execute("DELETE FROM settings WHERE key = ?1", [ALIST_SCAN_KEY])?;
        }
        if !cfg.cache_dir.is_empty() {
            tx.execute(
                "INSERT OR IGNORE INTO cache_roots VALUES (?1)",
                [&cfg.cache_dir],
            )?;
        }
        Self::write_setting(&tx, "app_config", &raw)?;
        tx.commit()?;
        Ok(())
    }

    pub fn cache_roots(&self) -> Result<Vec<String>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare("SELECT path FROM cache_roots")?;
        let rows = stmt.query_map([], |r| r.get(0))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn artwork(&self, key: &str) -> Result<Artwork> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(
            "SELECT manual, automatic, original FROM artwork_cache WHERE track_key = ?1", [key],
            |r| Ok(Artwork { manual: r.get(0)?, automatic: r.get(1)?, original: r.get(2)? }),
        ).optional()?.unwrap_or_default())
    }

    pub fn save_artwork(&self, key: &str, art: &Artwork) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "INSERT INTO artwork_cache(track_key, manual, automatic, original) VALUES(?1, ?2, ?3, ?4)
             ON CONFLICT(track_key) DO UPDATE SET manual=excluded.manual,
             automatic=excluded.automatic, original=excluded.original",
            params![key, art.manual, art.automatic, art.original],
        )?;
        Ok(())
    }

    pub fn uses_artwork(&self, url: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM artwork_cache WHERE manual=?1 OR automatic=?1)",
            [url], |r| r.get(0),
        )?)
    }

    // Resolve a whole page or queue together; never open the audio files while listing songs.
    pub fn apply_artwork(&self, tracks: &mut [Track]) -> Result<()> {
        if tracks.is_empty() { return Ok(()); }
        let keys = serde_json::to_string(&tracks.iter().map(Track::key).collect::<Vec<_>>())?;
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT t.key, COALESCE(a.manual, a.automatic, a.original)
             FROM json_each(?1) t JOIN artwork_cache a ON t.value=a.track_key",
        )?;
        let mut rows = stmt.query([keys])?;
        while let Some(row) = rows.next()? {
            let track = &mut tracks[row.get::<_, usize>(0)?];
            if let Some(url) = row.get::<_, Option<String>>(1)? {
                track.cover_url = Some(url);
            } else if track.cover_url.as_deref().is_some_and(|url| url.starts_with(ARTWORK_PREFIX)) {
                track.cover_url = None;
            }
        }
        Ok(())
    }

    // --- Platform VIP Cookies (Windows Credential Manager + fallback) ---

    pub fn save_cookie(&self, source: &str, cookie: &str) -> Result<()> {
        let valid = match source {
            "spotify" | "tidal" | "soundcloud" => {
                let prefix = if source == "soundcloud" { "OAuth " } else { "Bearer " };
                let token = cookie.strip_prefix(prefix).unwrap_or(cookie).trim_end_matches('=');
                !token.is_empty() && token.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.~+/".contains(&b))
            }
            "youtube" => (20..=100).contains(&cookie.len())
                && cookie.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b)),
            "jamendo" => cookie.strip_prefix("client_id=").is_some_and(|id| {
                !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
            }),
            "joox" => ["key", "country", "uid", "usk"].iter().all(|field| {
                cookie.split(';').filter_map(|s| s.trim().split_once('='))
                    .any(|(k, v)| k == *field && !v.is_empty() && v.bytes().all(|b| b.is_ascii_graphic()))
            }) && !cookie.contains(['\r', '\n', '\0']),
            "netease" | "bilibili" => {
                let field = if source == "netease" { "MUSIC_U" } else { "SESSDATA" };
                !cookie.contains(['\r', '\n', '\0']) && cookie.split(';').any(|pair| {
                    pair.trim().split_once('=').is_some_and(|(k, v)| k == field && !v.trim().is_empty())
                })
            }
            _ => cookie.contains('=') && !cookie.contains(['\r', '\n', '\0']),
        };
        if !valid {
            return Err(StorageError::InvalidCredential);
        }
        if source == "qq" && !qq_music_login(cookie) {
            return Err(StorageError::InvalidMusicLogin);
        }
        if self.use_os_keyring && cfg!(windows) {
            keyring::Entry::new(KEYRING_SERVICE, source)
                .and_then(|entry| entry.set_password(cookie))
                .map_err(|_| StorageError::CredentialStore)?;
            self.conn.lock().unwrap().execute(
                "DELETE FROM settings WHERE key = ?1",
                [format!("cookie_fallback:{source}")],
            )?;
            return Ok(());
        }
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![format!("cookie_fallback:{source}"), cookie],
        )?;
        Ok(())
    }

    pub fn get_cookie(&self, source: &str) -> Result<Option<String>> {
        if self.use_os_keyring {
            if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, source) {
                if let Ok(pw) = entry.get_password() {
                    if !pw.is_empty() {
                        return Ok(Some(pw));
                    }
                }
            }
        }
        let conn = self.conn.lock().unwrap();
        let val: Option<String> = conn
            .query_row(
                "SELECT value FROM settings WHERE key = ?1",
                params![format!("cookie_fallback:{source}")],
                |r| r.get(0),
            )
            .optional()?;
        Ok(val.filter(|s| !s.is_empty()))
    }

    pub fn delete_cookie(&self, source: &str) -> Result<()> {
        if self.use_os_keyring {
            if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, source) {
                match entry.delete_credential() {
                    Ok(()) | Err(keyring::Error::NoEntry) => {}
                    Err(_) => return Err(StorageError::CredentialStore),
                }
            }
        }
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "DELETE FROM settings WHERE key IN (?1, ?2)",
            params![
                format!("cookie_marker:{source}"),
                format!("cookie_fallback:{source}")
            ],
        )?;
        Ok(())
    }

    pub fn list_logged_in_sources(&self) -> Result<Vec<String>> {
        let mut out = Vec::new();
        for &s in music_model::ONLINE_SOURCES {
            if self.get_cookie(s)?.is_some_and(|c| s != "qq" || qq_music_login(&c)) {
                out.push(s.to_string());
            }
        }
        Ok(out)
    }

    // --- Unified Cross-Platform Playlists ---

    fn playlist_name(name: &str) -> Result<&str> {
        let name = name.trim();
        if name.is_empty() || name.chars().count() > 80 {
            return Err(StorageError::InvalidPlaylistName);
        }
        Ok(name)
    }

    pub fn create_playlist(
        &self,
        name: &str,
        description: Option<&str>,
        tracks: &[Track],
    ) -> Result<String> {
        let name = Self::playlist_name(name)?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let id: String = tx.query_row(
            "INSERT INTO playlists (id, name, description, created_at)
             VALUES ('pl_' || lower(hex(randomblob(16))), ?1, ?2, ?3) RETURNING id",
            params![name, description, now_ts()],
            |row| row.get(0),
        )?;
        Self::insert_tracks(&tx, &id, tracks)?;
        tx.commit()?;
        Ok(id)
    }

    pub fn rename_playlist(&self, id: &str, name: &str) -> Result<()> {
        let name = Self::playlist_name(name)?;
        if self.conn.lock().unwrap().execute(
            "UPDATE playlists SET name = ?2 WHERE id = ?1 AND id <> 'favorites'",
            params![id, name],
        )? == 0
        {
            return Err(StorageError::InvalidPlaylist);
        }
        Ok(())
    }

    pub fn delete_playlist(&self, id: &str) -> Result<()> {
        if self.conn.lock().unwrap().execute(
            "DELETE FROM playlists WHERE id = ?1 AND id <> 'favorites'",
            [id],
        )? == 0
        {
            return Err(StorageError::InvalidPlaylist);
        }
        Ok(())
    }

    pub fn list_playlists(&self) -> Result<Vec<Playlist>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT p.id, p.name, p.description,
                    COALESCE(p.cover_url, (SELECT COALESCE(a.manual, a.automatic, a.original,
                         CASE WHEN a.track_key IS NULL THEN json_extract(track_json, '$.cover_url') END) AS image
                       FROM playlist_tracks pt LEFT JOIN artwork_cache a ON pt.track_key=a.track_key
                       WHERE playlist_id=p.id AND image IS NOT NULL ORDER BY position LIMIT 1)),
                    (SELECT COUNT(*) FROM playlist_tracks pt WHERE pt.playlist_id = p.id)
             FROM playlists p ORDER BY p.created_at ASC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Playlist {
                id: r.get(0)?,
                source: "local_playlist".to_string(),
                name: r.get(1)?,
                description: r.get(2)?,
                cover_url: r.get(3)?,
                creator: None,
                track_count: r.get::<_, i64>(4)? as usize,
                tracks: Vec::new(),
            })
        })?;
        rows.collect::<std::result::Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    pub fn get_playlist(&self, playlist_id: &str) -> Result<Option<Playlist>> {
        let conn = self.conn.lock().unwrap();
        let mut pl: Playlist = match conn
            .query_row(
                "SELECT id, name, description, cover_url FROM playlists WHERE id = ?1",
                params![playlist_id],
                |r| {
                    Ok(Playlist {
                        id: r.get(0)?,
                        source: "local_playlist".to_string(),
                        name: r.get(1)?,
                        description: r.get(2)?,
                        cover_url: r.get(3)?,
                        creator: None,
                        track_count: 0,
                        tracks: Vec::new(),
                    })
                },
            )
            .optional()?
        {
            Some(p) => p,
            None => return Ok(None),
        };

        let mut stmt = conn.prepare(
            "SELECT track_json FROM playlist_tracks WHERE playlist_id = ?1 ORDER BY position ASC",
        )?;
        let tracks_iter = stmt.query_map(params![playlist_id], |r| r.get::<_, String>(0))?;
        for raw in tracks_iter {
            let t: Track = serde_json::from_str(&raw?)?;
            pl.tracks.push(t);
        }
        drop(stmt);
        drop(conn);
        self.apply_artwork(&mut pl.tracks)?;
        pl.track_count = pl.tracks.len();
        if pl.cover_url.is_none() {
            pl.cover_url = pl.tracks.iter().find_map(|t| t.cover_url.clone());
        }
        Ok(Some(pl))
    }

    fn insert_tracks(conn: &Connection, id: &str, tracks: &[Track]) -> Result<usize> {
        let start: i64 = conn.query_row(
            "SELECT COALESCE(MAX(position), -1) + 1 FROM playlist_tracks WHERE playlist_id = ?1",
            [id],
            |r| r.get(0),
        )?;
        let mut insert = conn.prepare(
            "INSERT INTO playlist_tracks (playlist_id, track_key, position, track_json)
             VALUES (?1, ?2, ?3, ?4) ON CONFLICT(playlist_id, track_key) DO NOTHING",
        )?;
        let mut added = 0;
        for track in tracks {
            let key = track.key();
            added += insert.execute(params![
                id,
                key,
                start + added as i64,
                serde_json::to_string(track)?
            ])?;
            if id == "favorites" {
                conn.execute(
                    "UPDATE offline_cache SET pinned = pinned | 1 WHERE track_key = ?1",
                    [&key],
                )?;
            }
        }
        Ok(added)
    }

    pub fn add_tracks_to_playlist(&self, id: &str, tracks: &[Track]) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let added = Self::insert_tracks(&tx, id, tracks)?;
        tx.commit()?;
        Ok(added)
    }

    pub fn remove_tracks_from_playlist(&self, id: &str, keys: &[String]) -> Result<()> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        for key in keys {
            tx.execute(
                "DELETE FROM playlist_tracks WHERE playlist_id = ?1 AND track_key = ?2",
                params![id, key],
            )?;
            if id == "favorites" {
                tx.execute(
                    "UPDATE offline_cache SET pinned = pinned & ~1 WHERE track_key = ?1",
                    [key],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    // --- Seamless Source-Switch Bindings (Overseas / Grey Track -> Working Source) ---

    pub fn save_binding(&self, primary_key: &str, bound: &Track) -> Result<()> {
        let raw = serde_json::to_string(bound)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO track_bindings (primary_key, bound_track_json, updated_at)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(primary_key) DO UPDATE SET bound_track_json = excluded.bound_track_json, updated_at = excluded.updated_at",
            params![primary_key, raw, now_ts()],
        )?;
        Ok(())
    }

    pub fn get_binding(&self, primary_key: &str) -> Result<Option<Track>> {
        let conn = self.conn.lock().unwrap();
        let raw: Option<String> = conn
            .query_row(
                "SELECT bound_track_json FROM track_bindings WHERE primary_key = ?1",
                params![primary_key],
                |r| r.get(0),
            )
            .optional()?;
        raw.map(|s| serde_json::from_str(&s).map_err(Into::into))
            .transpose()
    }

    // --- Offline Verified Audio Cache ---

    pub fn upsert_offline_cache(&self, entry: &CachedEntry) -> Result<()> {
        let track_json = serde_json::to_string(&entry.track)?;
        let conn = self.conn.lock().unwrap();
        conn.execute(
            "INSERT INTO offline_cache (track_key, track_json, file_path, ext, size_bytes, lrc, trans_lrc, pinned, last_played_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8 | EXISTS(SELECT 1 FROM playlist_tracks WHERE playlist_id = 'favorites' AND track_key = ?1), ?9)
             ON CONFLICT(track_key) DO UPDATE SET
                track_json = excluded.track_json,
                file_path = excluded.file_path,
                ext = excluded.ext,
                size_bytes = excluded.size_bytes,
                lrc = COALESCE(excluded.lrc, offline_cache.lrc),
                trans_lrc = COALESCE(excluded.trans_lrc, offline_cache.trans_lrc),
                pinned = offline_cache.pinned | excluded.pinned,
                last_played_at = excluded.last_played_at",
            params![
                entry.track_key,
                track_json,
                entry.file_path,
                entry.ext,
                entry.size_bytes as i64,
                entry.lrc,
                entry.trans_lrc,
                if entry.downloaded { 2 } else { i32::from(entry.pinned) },
                now_ts()
            ],
        )?;
        Ok(())
    }

    pub fn pin_download(&self, key: &str, path: &str) -> Result<bool> {
        let changed = self.conn.lock().unwrap().execute(
            "UPDATE offline_cache SET pinned = pinned | 2 WHERE track_key = ?1 AND file_path = ?2",
            params![key, path],
        )?;
        Ok(changed != 0)
    }

    pub fn remove_offline_cache(&self, key: &str, path: &str) -> Result<bool> {
        remove_cache_file(&mut self.conn.lock().unwrap(), key, path)
    }

    pub fn save_cached_lyrics(&self, key: &str, bundle: &LyricBundle) -> Result<()> {
        if bundle.lrc.trim().is_empty() {
            return Ok(());
        }
        self.conn.lock().unwrap().execute(
            "UPDATE offline_cache SET lrc = ?1, trans_lrc = ?2, roma_lrc = ?3 WHERE track_key = ?4",
            params![bundle.lrc, bundle.trans_lrc, bundle.roma_lrc, key],
        )?;
        Ok(())
    }

    pub fn cached_lyrics(&self, key: &str) -> Result<Option<LyricBundle>> {
        let conn = self.conn.lock().unwrap();
        Ok(conn.query_row(
            "SELECT lrc, trans_lrc, roma_lrc FROM offline_cache WHERE track_key = ?1 AND length(trim(lrc)) > 0",
            [key],
            |r| Ok(LyricBundle { lrc: r.get(0)?, trans_lrc: r.get(1)?, roma_lrc: r.get(2)? }),
        ).optional()?)
    }

    pub fn get_offline_cache(&self, track_key: &str) -> Result<Option<CachedEntry>> {
        let conn = self.conn.lock().unwrap();
        let row = conn
            .query_row(
                "SELECT track_key, track_json, file_path, ext, size_bytes, lrc, trans_lrc, pinned
                 FROM offline_cache WHERE track_key = ?1",
                params![track_key],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, i64>(4)? as u64,
                        r.get::<_, Option<String>>(5)?,
                        r.get::<_, Option<String>>(6)?,
                        r.get::<_, i64>(7)?,
                    ))
                },
            )
            .optional()?;

        match row {
            Some((key, raw_track, file_path, ext, size_bytes, lrc, trans_lrc, pinned)) => {
                let path = Path::new(&file_path);
                // A disconnected drive is not evidence that a download was deleted.
                if matches!(path.try_exists(), Ok(false)) && path.parent().is_some_and(Path::is_dir)
                {
                    conn.execute(
                        "DELETE FROM offline_cache WHERE track_key = ?1",
                        params![key],
                    )?;
                    return Ok(None);
                }
                conn.execute(
                    "UPDATE offline_cache SET last_played_at = ?1 WHERE track_key = ?2",
                    params![now_ts(), key],
                )?;
                Ok(Some(CachedEntry {
                    track_key: key,
                    track: serde_json::from_str(&raw_track)?,
                    file_path,
                    ext,
                    size_bytes,
                    lrc,
                    trans_lrc,
                    pinned: pinned != 0,
                    downloaded: pinned & 2 != 0,
                }))
            }
            None => Ok(None),
        }
    }

    pub fn list_offline_cache(&self) -> Result<Vec<CachedEntry>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT c.track_key, c.track_json, c.file_path, c.ext, c.size_bytes, c.lrc, c.trans_lrc, c.pinned,
                    COALESCE(a.manual, a.automatic, a.original,
                      CASE WHEN a.track_key IS NULL THEN json_extract(c.track_json, '$.cover_url') END)
             FROM offline_cache c LEFT JOIN artwork_cache a ON c.track_key=a.track_key ORDER BY last_played_at DESC",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)? as u64,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, Option<String>>(8)?,
            ))
        })?;
        let rows = rows.collect::<rusqlite::Result<Vec<_>>>()?;
        drop(stmt);
        drop(conn);
        let mut out = Vec::with_capacity(rows.len());
        for (track_key, raw, file_path, ext, size_bytes, lrc, trans_lrc, pinned, cover_url) in rows {
            if Path::new(&file_path).exists() {
                let mut track: Track = serde_json::from_str(&raw)?;
                track.cover_url = cover_url;
                out.push(CachedEntry {
                    track_key,
                    track,
                    file_path,
                    ext,
                    size_bytes,
                    lrc,
                    trans_lrc,
                    pinned: pinned != 0,
                    downloaded: pinned & 2 != 0,
                });
            }
        }
        Ok(out)
    }

    /// The audio engine must approve ownership and exclude the active file.
    pub fn enforce_cache_budget(
        &self,
        max_bytes: u64,
        can_remove: impl Fn(&str, &Path) -> bool,
    ) -> Result<Vec<PathBuf>> {
        let mut conn = self.conn.lock().unwrap();
        let mut total: u64 = conn.query_row(
            "SELECT COALESCE(SUM(size_bytes), 0) FROM offline_cache",
            [],
            |r| r.get::<_, i64>(0),
        )? as u64;
        if total <= max_bytes {
            return Ok(Vec::new());
        }

        let mut stmt = conn.prepare(
            "SELECT track_key, file_path, size_bytes FROM offline_cache
             WHERE pinned = 0 ORDER BY last_played_at ASC",
        )?;
        let candidates: Vec<(String, String, u64)> = stmt
            .query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, i64>(2)? as u64,
                ))
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        drop(stmt);

        let mut evicted = Vec::new();
        for (key, path, sz) in candidates {
            if total <= max_bytes {
                break;
            }
            if can_remove(&key, Path::new(&path)) && remove_cache_file(&mut conn, &key, &path)? {
                total = total.saturating_sub(sz);
                evicted.push(PathBuf::from(path));
            }
        }
        Ok(evicted)
    }

    // --- Alist Cloud Drive & Local Disk Zero-Download Virtual Index ---

    pub fn replace_local_index(&self, dirs: &[String], tracks: &[Track]) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if let Some(raw) = Self::raw_setting(&tx, "app_config")? {
            if serde_json::from_str::<AppConfig>(&raw)?.local_dirs != dirs {
                return Err(StorageError::IndexChanged);
            }
        }
        tx.execute("DELETE FROM alist_tracks WHERE source_kind = 'local'", [])?;
        let count = Self::index_tracks(&tx, "local", tracks, None)?;
        tx.commit()?;
        Ok(count)
    }

    pub fn fill_indexed_cover(&self, track: &Track, url: &str) -> Result<()> {
        self.conn.lock().unwrap().execute(
            "UPDATE alist_tracks SET cover_url = ?1 WHERE path = ?2 AND source_kind = ?3
             AND title = ?4 AND artist = ?5 AND album = ?6 AND COALESCE(trim(cover_url), '') = ''",
            params![url, track.id, track.source, track.title, track.artist, track.album],
        )?;
        Ok(())
    }

    pub fn is_local_indexed(&self, path: &str) -> Result<bool> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT EXISTS(SELECT 1 FROM alist_tracks WHERE path = ?1 AND source_kind = 'local')",
            [path],
            |r| r.get(0),
        )?)
    }

    pub fn next_alist_scan_id(&self) -> Result<i64> {
        Ok(self.conn.lock().unwrap().query_row(
            "SELECT COALESCE(MAX(scan_id), 0) + 1 FROM alist_tracks WHERE source_kind = 'alist'",
            [],
            |r| r.get(0),
        )?)
    }

    // The cursor, page marks and final removal must survive a crash together.
    pub fn save_alist_scan(
        &self,
        source: u64,
        scan_id: i64,
        done: bool,
        tracks: &[Track],
        progress: &impl serde::Serialize,
    ) -> Result<()> {
        let raw = serde_json::to_string(progress)?;
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if alist_source(&Self::config(&tx)?) != source {
            return Err(StorageError::IndexChanged);
        }
        if !tracks.is_empty() {
            Self::index_tracks(&tx, "alist", tracks, Some(scan_id))?;
        }
        if done {
            tx.execute(
                "DELETE FROM alist_tracks WHERE source_kind = 'alist' AND scan_id != ?1",
                [scan_id],
            )?;
        }
        Self::write_setting(&tx, ALIST_SCAN_KEY, &raw)?;
        tx.commit()?;
        Ok(())
    }

    pub fn upsert_indexed_tracks(&self, source_kind: &str, tracks: &[Track]) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        let count = Self::index_tracks(&tx, source_kind, tracks, None)?;
        tx.commit()?;
        Ok(count)
    }

    fn index_tracks(conn: &Connection, source_kind: &str, tracks: &[Track], scan_id: Option<i64>) -> Result<usize> {
        let mut stmt = conn.prepare(
            "INSERT INTO alist_tracks (path, source_kind, title, artist, album, ext, size_bytes, duration_sec, cover_url, scraped, scan_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, COALESCE(?11, 0))
             ON CONFLICT(path) DO UPDATE SET
                title = CASE WHEN alist_tracks.scraped = 1 AND excluded.scraped = 0 THEN alist_tracks.title ELSE excluded.title END,
                artist = CASE WHEN alist_tracks.scraped = 1 AND excluded.scraped = 0 THEN alist_tracks.artist ELSE excluded.artist END,
                album = CASE WHEN alist_tracks.scraped = 1 AND excluded.scraped = 0 THEN alist_tracks.album ELSE excluded.album END,
                size_bytes = excluded.size_bytes,
                duration_sec = CASE WHEN excluded.duration_sec > 0 THEN excluded.duration_sec ELSE alist_tracks.duration_sec END,
                cover_url = COALESCE(excluded.cover_url, alist_tracks.cover_url),
                scraped = MAX(alist_tracks.scraped, excluded.scraped),
                scan_id = COALESCE(?11, alist_tracks.scan_id)
             WHERE alist_tracks.source_kind = excluded.source_kind",
        )?;
        let mut count = 0;
        for t in tracks {
            let Some(path) = t.extra.get("path") else { continue };
            let ext = t.extra.get("ext").map_or("flac", String::as_str);
            let size_bytes: i64 = t.extra.get("size_bytes").and_then(|v| v.parse().ok()).unwrap_or(0);
            let scraped = t.extra.get("scraped").is_some_and(|s| s == "1");
            count += stmt.execute(params![
                path, source_kind, t.title, t.artist, t.album, ext, size_bytes, t.duration_sec,
                t.cover_url, scraped, scan_id,
            ])?;
        }
        Ok(count)
    }

    pub fn unscraped_alist(&self) -> Result<Vec<Track>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "SELECT path, source_kind, title, artist, album, ext, size_bytes, duration_sec, cover_url, scraped
             FROM alist_tracks WHERE source_kind = 'alist' AND scraped = 0 ORDER BY path LIMIT 40",
        )?;
        let rows = stmt.query_map([], Self::indexed_track)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn update_scraped_alist(&self, cfg: &AppConfig, tracks: &[Track]) -> Result<usize> {
        let mut conn = self.conn.lock().unwrap();
        let tx = conn.transaction()?;
        if alist_source(&Self::config(&tx)?) != alist_source(cfg) {
            return Ok(0);
        }
        let mut stmt = tx.prepare(
            "UPDATE alist_tracks SET title = ?2, artist = ?3, album = ?4,
             cover_url = COALESCE(?5, cover_url), scraped = 1
             WHERE path = ?1 AND source_kind = 'alist' AND scraped = 0",
        )?;
        let mut count = 0;
        for t in tracks {
            if let Some(path) = t.extra.get("path") {
                count += stmt.execute(params![path, t.title, t.artist, t.album, t.cover_url])?;
            }
        }
        drop(stmt);
        tx.commit()?;
        Ok(count)
    }

    pub fn search_indexed_tracks(&self, query: &str, limit: usize) -> Result<Vec<Track>> {
        self.indexed_page(query, limit, 0)
    }

    // Saved playlists and history outlive their files. Only recommend live index rows.
    pub fn recommendation_index(&self) -> Result<Vec<Track>> {
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            "WITH sample AS (SELECT path FROM alist_tracks ORDER BY scraped DESC, title, path LIMIT 100)
             SELECT path, source_kind, title, artist, album, ext, size_bytes, duration_sec,
                    COALESCE(a.manual, a.automatic, cover_url), scraped
             FROM alist_tracks LEFT JOIN artwork_cache a ON a.track_key=source_kind || ':' || path WHERE path IN (
                 SELECT path FROM sample
                 UNION ALL SELECT substr(track_key, 7) FROM playlist_tracks
                   WHERE playlist_id = 'favorites' AND substr(track_key, 1, 6) IN ('local:', 'alist:')
                 UNION ALL SELECT json_extract(item.value, '$.id') FROM settings s, json_each(s.value, '$.recent') item
                   WHERE s.key = 'history' AND json_extract(item.value, '$.source') IN ('local', 'alist')
             ) ORDER BY scraped DESC, title, path",
        )?;
        let rows = stmt.query_map([], Self::indexed_track)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn indexed_page(&self, query: &str, limit: usize, offset: usize) -> Result<Vec<Track>> {
        let query = query.trim();
        let mut pattern = String::with_capacity(query.len() + 2);
        pattern.push('%');
        for ch in query.chars() {
            if matches!(ch, '\\' | '%' | '_') {
                pattern.push('\\');
            }
            pattern.push(ch);
        }
        pattern.push('%');
        let conn = self.conn.lock().unwrap();
        let mut stmt = conn.prepare(
            r"SELECT path, source_kind, title, artist, album, ext, size_bytes, duration_sec,
                     COALESCE(a.manual, a.automatic, cover_url), scraped
              FROM alist_tracks LEFT JOIN artwork_cache a ON a.track_key=source_kind || ':' || path
              WHERE ?1 = '%%' OR title LIKE ?1 ESCAPE '\' OR artist LIKE ?1 ESCAPE '\'
                 OR album LIKE ?1 ESCAPE '\' OR path LIKE ?1 ESCAPE '\'
                 OR (?3 AND ((title || ' ' || artist) LIKE ?1 ESCAPE '\' OR (artist || ' ' || title) LIKE ?1 ESCAPE '\'))
              ORDER BY scraped DESC, title ASC, path ASC
              LIMIT ?2 OFFSET ?4",
        )?;
        let rows = stmt.query_map(
            params![pattern, limit as i64, query.contains(' '), offset as i64],
            Self::indexed_track,
        )?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn indexed_track(r: &rusqlite::Row<'_>) -> rusqlite::Result<Track> {
        let path: String = r.get(0)?;
        let mut extra = HashMap::from([
            ("path".into(), path.clone()),
            ("ext".into(), r.get(5)?),
            ("size_bytes".into(), r.get::<_, i64>(6)?.to_string()),
        ]);
        if r.get::<_, bool>(9)? {
            extra.insert("scraped".into(), "1".into());
        }
        Ok(Track {
            id: path,
            source: r.get(1)?,
            title: r.get(2)?,
            artist: r.get(3)?,
            album: r.get(4)?,
            duration_sec: r.get::<_, i64>(7)? as u32,
            cover_url: r.get(8)?,
            extra,
            ..Default::default()
        })
    }
}

fn remove_cache_file(conn: &mut Connection, key: &str, path: &str) -> Result<bool> {
    let tx = conn.transaction()?;
    if tx.execute(
        "DELETE FROM offline_cache WHERE track_key = ?1 AND file_path = ?2",
        params![key, path],
    )? == 0
    {
        return Ok(false);
    }
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
        _ => {}
    }
    tx.commit()?;
    Ok(true)
}

fn now_ts() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}
