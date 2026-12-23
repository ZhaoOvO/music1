import { invoke } from "@tauri-apps/api/core";
import type {
  AppConfig,
  CachedEntry,
  InitialProfile,
  Inspection,
  LibraryHistory,
  LyricBundle,
  PlayOptions,
  Quality,
  PlayerStatus,
  Playlist,
  PluginMeta,
  QrLoginPoll,
  QrLoginSession,
  TopList,
  Track,
  UnifiedTrackGroup,
} from "./types";

export const emptyPlayer: PlayerStatus = {
  current_track: null, active_source: null, playing: false, loading: false, direct: false,
  position_sec: 0, duration_sec: 0, volume: 0.85, cached_offline: false,
  queue: [], queue_index: 0, quality: null, format: null, sample_rate_hz: null,
  bitrate_kbps: null, bit_depth: null, play_mode: "list", sleep_remaining_sec: null,
};

export const isTauri = () =>
  typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

async function call<T>(cmd: string, args?: Record<string, unknown>, fallback?: T): Promise<T> {
  if (!isTauri()) {
    if (fallback !== undefined) return fallback;
    throw new Error("请在 Music1 Tauri 桌面客户端中运行此操作");
  }
  return invoke<T>(cmd, args);
}

export const api = {
  loadProfile: (legacy: LibraryHistory | null, lyrics: Record<string, number>) =>
    call<InitialProfile>("load_profile", { legacy, lyrics }),
  setPreference: (key: string, value: number) => call<void>("set_preference", { key, value }),
  resetLyricStyle: () => call<void>("reset_lyric_style"),
  watchLyricUnlock: (vertical: boolean | null) => call<void>("watch_lyric_unlock", { vertical }),
  saveHistory: (history: LibraryHistory) => call<void>("save_history", { history }),
  chooseFolder: () => call<string | null>("choose_folder"),
  configureCache: (dir: string, limit: number) => call<void>("configure_cache", { dir, limit }),
  clearCache: () => call<number>("clear_cache"),
  alistService: (start: boolean) => call<string>("alist_service", { start }),
  showMain: (lyricsSettings = false) => call<void>("show_main", { lyricsSettings }),
  quit: () => call<void>("quit"),
  moveQueued: (from: number, to: number) => call<PlayerStatus>("move_queued", { from, to }),

  searchUnified: (query: string, sources?: string[]) =>
    call<UnifiedTrackGroup[]>("search_unified", { query, sources: sources ?? null }, []),

  listToplists: () => call<TopList[]>("list_toplists", {}, []),

  resolvePlaylist: (source: string, idOrUrl: string) =>
    call<Playlist>("resolve_playlist", { source, idOrUrl }),

  playTrack: (track: Track, options: PlayOptions) =>
    call<[PlayerStatus, string | null]>("play_track", { track, options }),

  sourceOptions: (track: Track, exclude: string[] = []) => call<Track[]>("source_options", { track, exclude }),
  inspectSource: (track: Track) => call<Inspection>("inspect_source", { track }),
  openWebPlayer: (track: Track | null, browser = false) => call<void>("open_web_player", { track, browser }),

  queueNext: (track: Track, alternatives: Track[]) =>
    call<PlayerStatus>("queue_next", { track, alternatives }),

  setQuality: (quality: Quality) => call<void>("set_quality", { quality }),

  playerControl: (action: string, value?: number) =>
    call<PlayerStatus>("player_control", { action, value: value ?? null }),

  getPlayerStatus: () => call<PlayerStatus>("get_player_status", {}, emptyPlayer),
  playerProgress: () => call<[number, number | null]>("player_progress"),
  setLoop: (key: string, range: [number, number] | null) => call<PlayerStatus>("set_loop_range", { key, range }),

  lyricClock: () => call<[seconds: number, playing: boolean, advancing: boolean]>("lyric_clock"),
  getLyrics: (track: Track) =>
    call<[LyricBundle, boolean]>("get_lyrics", { track }, [{ lrc: "", trans_lrc: null, roma_lrc: null }, false]),
  bindLyrics: (key: string, lrc: string) => call<void>("bind_lyrics", { key, lrc }),

  listLocalPlaylists: () =>
    call<Playlist[]>("list_local_playlists", {}, [
      {
        id: "favorites",
        source: "local_playlist",
        name: "我喜欢的音乐",
        description: "跨平台收藏与永久离线缓存歌单",
        cover_url: null,
        creator: null,
        track_count: 0,
        tracks: [],
      },
    ]),

  getLocalPlaylist: (id: string) => call<Playlist | null>("get_local_playlist", { id }, null),

  createLocalPlaylist: (name: string, tracks: Track[] = []) =>
    call<string>("create_local_playlist", { name, tracks }),

  renamePlaylist: (id: string, name: string) => call<void>("rename_playlist", { id, name }),
  deletePlaylist: (id: string) => call<void>("delete_playlist", { id }),
  addToPlaylist: (id: string, tracks: Track[]) => call<number>("add_to_playlist", { id, tracks }),
  removeFromPlaylist: (id: string, keys: string[]) => call<void>("remove_from_playlist", { id, keys }),

  downloadTrack: (track: Track, alternatives: Track[]) => call<void>("download_track", { track, alternatives }),
  deleteDownload: (key: string) => call<void>("delete_download", { key }),
  setEffect: (preset: string) => call<void>("set_effect", { preset }),
  setSleepTimer: (seconds: number | null) => call<PlayerStatus>("set_sleep_timer", { seconds }),

  listOfflineCache: () => call<CachedEntry[]>("list_offline_cache", {}, []),

  scanLocalDirs: () => call<number>("scan_local_dirs"),

  recommendationIndex: () => call<Track[]>("recommendation_index", {}, []),

  searchAlistLibrary: (query: string, offset = 0) =>
    call<Track[]>("search_alist_library", { query, offset }, []),

  getConfig: () =>
    call<AppConfig>("get_config", {}, {
      cache_dir: "",
      alist_mode: "external",
      alist_dir: "",
      alist_url: "",
      alist_token: "",
      alist_root_path: "/",
      local_dirs: [],
      max_cache_gb: 15,
      preferred_quality: "lossless",
      source_settings: {},
      online_first: false,
      prefer_mp3: false,
      llm_base_url: "https://api.openai.com/v1",
      llm_api_key: "",
      llm_model: "gpt-4o-mini",
    }),

  saveConfig: (section: "local" | "alist" | "dj" | "online_first" | "prefer_mp3" | "sources", config: AppConfig) => call<void>("save_config", { section, config }),

  listLoggedInSources: () => call<string[]>("list_logged_in_sources", {}, []),
  checkLogin: (source: string) => call<boolean | null>("check_login", { source }),

  openQQLogin: () => call<void>("open_qq_login"),
  saveQQLogin: () => call<void>("save_qq_login"),

  qrLoginCreate: (source: string) => call<QrLoginSession>("qr_login_create", { source }),

  qrLoginPoll: (source: string, key: string) =>
    call<QrLoginPoll>("qr_login_poll", { source, key }),

  saveManualCookie: (source: string, cookie: string) =>
    call<void>("save_manual_cookie", { source, cookie }),

  logoutSource: (source: string) => call<void>("logout_source", { source }),

  listPlugins: () => call<PluginMeta[]>("list_plugins", {}, []),

  readPlugin: (source: string) => call<string>("read_plugin", { source }, ""),

  savePlugin: (source: string, code: string) => call<void>("save_plugin", { source, code }),

  resetPlugins: () => call<void>("reset_plugins"),

  aiScrapeAlist: () => call<number>("ai_scrape_alist"),

  aiCurateDj: (prompt: string) => call<Playlist>("ai_curate_dj", { prompt }),

  aiDiagnosePlugin: (source: string, errorMessage: string) =>
    call<string>("ai_diagnose_plugin", { source, errorMessage }),
};
