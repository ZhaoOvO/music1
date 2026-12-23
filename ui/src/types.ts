export type Quality = "standard" | "high" | "lossless" | "hires";

export const archives: Record<string, string> = {
  fma: "FMA", opengameart: "OpenGameArt", wikimedia: "维基共享资源",
};
export const episodes: Record<string, string> = {
  ximalaya: "喜马拉雅", itunes: "Apple 播客", lizhi: "荔枝 FM", qingting: "蜻蜓 FM", lrts: "懒人听书",
};
export const indexes: Record<string, string> = {
  gdstudio: "GD 音乐台", myfreemp3: "MyFreeMP3", buguyy: "布谷音乐", fangpi: "放屁音乐",
  gequbao: "歌曲宝", gequke: "歌曲客", gequhai: "歌曲海", fivesong: "5Song", heishan: "黑山音乐",
  sgogo: "搜歌网", xmfwav: "小蜜蜂音乐", kkws: "开开无损", yinyuedao: "音乐岛", leedodo: "乐多多",
  htqyy: "好听轻音乐网", yinyueku: "音乐库", xiageba: "下歌吧",
};
const catalogs: Record<string, string> = {
  apple: "Apple Music", qianqian: "千千音乐", spotify: "Spotify", deezer: "Deezer",
  streetvoice: "街声", moov: "MOOV 香港", bodian: "波点音乐", jiosaavn: "JioSaavn", suno: "Suno",
  tidal: "TIDAL", qobuz: "Qobuz", soundcloud: "SoundCloud", youtube: "YouTube 音乐",
};
export const ONLINE_LABELS: Record<string, string> = {
  netease: "网易云", qq: "QQ 音乐", kuwo: "酷我", kugou: "酷狗", migu: "咪咕",
  qishui: "汽水", bilibili: "B站", fivesing: "5sing", joox: "JOOX", jamendo: "Jamendo",
  audius: "Audius", ccmixter: "ccMixter", ...catalogs, ...archives, ...episodes, ...indexes,
};
export const SOURCE_LABELS: Record<string, string> = {
  ...ONLINE_LABELS, alist: "网盘", local: "本地", "offline-cache": "离线缓存",
};
export const catalogOnly = (source: string) => Object.hasOwn(catalogs, source) || Object.hasOwn(indexes, source);
export const standalone = (source: string) => Object.hasOwn(episodes, source) || Object.hasOwn(archives, source);
export const webOnly = (t: Track) => t.source === "lrts" || t.source === "qingting" || (t.source === "itunes" && t.extra.web_only === "1");
export const hasWebPlayer = (source: string) => Object.hasOwn(catalogs, source) || standalone(source) || source === "joox" || source === "gdstudio";
export const supportsDownload = (source: string) => source !== "local" && !Object.hasOwn(episodes, source);

export interface Inspection {
  status: "reachable" | "local" | "catalog" | "preview" | "denied" | "failed";
  detail: string;
  quality: Quality | null;
}

export interface SourceSettings {
  priority: "first" | "normal" | "last";
  quality: Quality | null;
}

export interface Track {
  id: string;
  source: string;
  title: string;
  artist: string;
  album: string;
  duration_sec: number;
  cover_url: string | null;
  isrc: string | null;
  is_vip: boolean;
  extra: Record<string, string>;
}

export interface UnifiedTrackGroup {
  fingerprint: string;
  primary: Track;
  alternatives: Track[];
}

export interface Playlist {
  id: string;
  source: string;
  name: string;
  description: string | null;
  cover_url: string | null;
  creator: string | null;
  track_count: number;
  tracks: Track[];
}

export interface TopList {
  id: string;
  source: string;
  name: string;
  cover_url: string | null;
  update_frequency: string | null;
}

export interface LyricBundle {
  lrc: string;
  trans_lrc: string | null;
  roma_lrc: string | null;
}

export interface CachedEntry {
  track_key: string;
  track: Track;
  file_path: string;
  ext: string;
  size_bytes: number;
  lrc: string | null;
  trans_lrc: string | null;
  pinned: boolean;
  downloaded: boolean;
}

export interface PlayOptions {
  insert?: boolean;
  queue?: Track[];
  queueIndex?: number;
  alternatives?: Record<string, Track[]>;
  preferred?: Track;
  refresh?: boolean;
}

export interface OutputFormat {
  rate: number;
  channels: number;
  sample: string;
}

export interface OutputStatus {
  active: string | null;
  format: OutputFormat | null;
  bufferFrames: number | null;
  exclusive: boolean;
  bitPerfect: boolean;
  dsdDriver: string | null;
  usingFallback: boolean;
}

export interface PlayerStatus {
  current_track: Track | null;
  pending_track?: Track;
  pending_seek_sec?: number;
  active_source: string | null;
  quality: Quality | null;
  format: string | null;
  sample_rate_hz: number | null;
  bitrate_kbps: number | null;
  bit_depth: number | null;
  channels?: number | null;
  decoded_rate_hz?: number | null;
  gain?: { mode: "off" | "estimate" | "track" | "album"; db: number; limited: boolean; missing: boolean };
  loop_range?: [number, number];
  output?: OutputStatus;
  direct: boolean;
  play_mode: "list" | "single" | "shuffle";
  sleep_remaining_sec: number | null;
  loading: boolean;
  playing: boolean;
  position_sec: number;
  duration_sec: number;
  volume: number;
  cached_offline: boolean;
  queue: Track[];
  queue_index: number;
}

export interface QrLoginSession {
  source: string;
  key: string;
  qr_url: string;
  qr_image_base64: string | null;
}

export type QrLoginPoll =
  | { status: "waiting" }
  | { status: "scanned" }
  | { status: "authorized"; nickname: string | null }
  | { status: "expired"; message: string };

export interface PluginMeta {
  id: string;
  name: string;
  version: string;
  supports_qr_login: boolean;
  supports_toplists: boolean;
}

export interface LibraryHistory {
  recent: Track[];
  searches: string[];
  following: string[];
  blocked: string[];
}

export interface InitialProfile {
  pid: number;
  dir: string;
  prefs: { preset: string; options: Record<string, number> };
  history: LibraryHistory | null;
}

export interface AppConfig {
  cache_dir: string;
  alist_mode: "external" | "demand" | "startup";
  alist_dir: string;
  alist_url: string;
  alist_token: string;
  alist_root_path: string;
  local_dirs: string[];
  max_cache_gb: number;
  preferred_quality: Quality;
  source_settings: Record<string, SourceSettings>;
  online_first: boolean;
  prefer_mp3: boolean;
  llm_base_url: string;
  llm_api_key: string;
  llm_model: string;
}
