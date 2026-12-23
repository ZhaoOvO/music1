import React, { useEffect, useMemo, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  CheckCircle2, ChevronDown, ChevronLeft, ChevronRight, ChevronUp, Clock3, Cloud, Compass, Download,
  Heart, Home, ListPlus, Loader2, Minus, Music2, Play, Plus, QrCode, RefreshCw,
  Search, Settings, Sparkles, Square, Trash2, UserRound, Wand2, X, Radio, Users, Pencil, PictureInPicture2,
} from "lucide-react";
import QRCode from "qrcode";
import { api, emptyPlayer, isTauri } from "./api";
import { Cover, PlayerBar, qualities, presets } from "./PlayerBar";
import { OutputSettings } from "./OutputSettings";
import { ShortcutSettings, useGlobalShortcuts, useWindowKeydown } from "./ShortcutSettings";
import { collectionSource, groupTracks, keyOf, mixTracks, playbackQueue, shareSource, type GroupBy } from "./library";
import { TrackList } from "./TrackList";
import { CloudBrowser, IndexedLibrary } from "./CloudBrowser";
import { useContextMenu } from "./ContextMenu";
import { useDownloads } from "./Downloads";
import { DownloadSettings } from "./DownloadSettings";
import { NetworkSettings } from "./NetworkSettings";
import { useMiniPlayer } from "./useMiniPlayer";
import { BrowseFolder, GeneralSettings, Option, StorageSettings } from "./LocalSettings";
import { profile, usePreference } from "./preferences";
import { archives, catalogOnly, episodes, hasWebPlayer, indexes, ONLINE_LABELS, SOURCE_LABELS, standalone, supportsDownload, webOnly } from "./types";
import { credentialHints, SourceInspector, SourcePreferences } from "./Sources";
import { DesktopLyricsSettings, LyricsStage, useLyrics } from "./Lyrics";
import type { AppConfig, CachedEntry, PlayOptions, Playlist, PluginMeta, QrLoginSession, Quality, TopList, Track, UnifiedTrackGroup } from "./types";

type Page = { tab: "home" | "search" | "cloud" | "recent" | "cache" | "studio" | "following" }
  | { tab: "collection"; kind: GroupBy | "daily" | "radio"; name: string; tracks: Track[]; sources?: Record<string, Track[]> }
  | { tab: "charts"; chart?: Playlist }
  | { tab: "playlist"; id: string };
const filters: Record<string, string> = { all: "全部", cloud: "本地 / 网盘", ...ONLINE_LABELS };
const mainFilters = ["all", "cloud", "netease", "qq", "kuwo", "kugou", "migu", "qishui", "bilibili", "apple"];
const moreFilters = {
  音乐平台: Object.keys(ONLINE_LABELS).filter(id => !mainFilters.includes(id) && !standalone(id) && !indexes[id]),
  公开音频: Object.keys(archives),
  播客与听书: Object.keys(episodes),
  第三方索引: Object.keys(indexes),
};
const searchHints: Record<string, string> = {
  bodian: "请粘贴波点音乐的单曲分享链接（含 musicId）",
  lizhi: "请粘贴荔枝 FM 的节目或声音单链接",
  suno: "请输入英文曲风（如 ambient），或粘贴 Suno 作品链接",
  fma: "请用专辑名或作者名搜索 FMA 馆藏",
};
const cloudViews = { library: "已索引歌曲", folders: "网盘目录", settings: "导入设置" };
const sections = { general: "常规", playback: "播放与设备", lyrics: "桌面歌词", shortcuts: "快捷键", download: "下载", storage: "缓存与资料", network: "网络", account: "平台授权", dj: "AI 电台", plugins: "音源管理" };

export function App() {
  const [history, setHistory] = useState<Page[]>([{ tab: "home" }]);
  const [histIdx, setHistIdx] = useState(0);
  const page = history[histIdx];
  const { tab } = page;
  const selectedLocalPlId = page.tab === "playlist" ? page.id : "";
  const [query, setQuery] = useState("");
  const [searched, setSearched] = useState("");
  const [sourceFilter, setSourceFilter] = useState("all");
  const [groups, setGroups] = useState<UnifiedTrackGroup[]>([]);
  const [searching, setSearching] = useState(false);
  const [searchError, setSearchError] = useState("");
  const [searchKind, setSearchKind] = useState<"track" | GroupBy>("track");
  const [searchHistory, setSearchHistory] = useState(profile.history.searches);
  const [suggest, setSuggest] = useState(false);
  const [following, setFollowing] = useState(profile.history.following);
  const [blocked, setBlocked] = useState(profile.history.blocked);
  const [recordSearches] = usePreference("recordSearches", 1);
  const [recordRecent] = usePreference("recordRecent", 1);
  const [exitOnClose] = usePreference("exitOnClose", 0);
  const [singleInsert] = usePreference("singleInsert", 0);
  const [desktopVisible, showDesktop] = usePreference("lyrics.visible", 0);
  const [desktopLocked, lockDesktop] = usePreference("lyrics.locked", 0);
  const [indexed, setIndexed] = useState<Track[]>([]);
  const [scanRevision, setScanRevision] = useState(0);
  const [favorites, setFavorites] = useState<Track[]>([]);
  const [downloadOnly, setDownloadOnly] = useState(false);
  const searchId = useRef(0);
  const searchInput = useRef<HTMLInputElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const [toplists, setToplists] = useState<TopList[]>([]);
  const [homeTracks, setHomeTracks] = useState<Track[]>([]);
  const [homeTitle, setHomeTitle] = useState("");
  const [homeLoading, setHomeLoading] = useState(true);
  const [localView, setLocalView] = useState<Playlist | null>(null);
  const viewedPlaylist = page.tab === "charts" ? page.chart : localView?.id === selectedLocalPlId ? localView : null;
  const [localPlaylists, setLocalPlaylists] = useState<Playlist[]>([]);
  const favKeys = useMemo(() => new Set(favorites.map(keyOf)), [favorites]);
  const [cloudView, setCloudView] = useState<keyof typeof cloudViews>("library");
  const cloudTracks = useRef<Track[]>([]);
  const [cachedList, setCachedList] = useState<CachedEntry[]>([]);
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [configError, setConfigError] = useState("");
  const [localDirInput, setLocalDirInput] = useState("");
  const [loggedSources, setLoggedSources] = useState<string[]>([]);
  const [loginStatus, setLoginStatus] = useState<Record<string, string>>({});
  const [recent, setRecent] = useState(profile.history.recent);
  const [player, setPlayer] = useState(emptyPlayer);
  const [preset, setPreset] = useState(profile.prefs.preset);
  const lastVolume = useRef(0.85);
  const [requested, setPending] = useState<Track | null>(null);
  const pending = requested ?? player.pending_track ?? null;
  const seekSequence = useRef(0);
  const [seeking, setSeeking] = useState<number | null>(null);
  const [failure, setFailure] = useState<{ message: string; retry?: () => void } | null>(null);
  const request = useRef(0);
  const lyrics = useLyrics(player);
  const [showLyrics, setShowLyrics] = useState(false);
  const [showQueue, setShowQueue] = useState(false);
  const [inspection, setInspection] = useState<Track[] | null>(null);
  const [picker, setPicker] = useState<{ tracks?: Track[]; rename?: Playlist } | null>(null);
  const [playlistName, setPlaylistName] = useState("");
  const dialog = useRef<HTMLDialogElement>(null);
  const [settings, setSettings] = useState<keyof typeof sections>("general");

  // Studio: QR Login, AI DJ & Script Workshop
  const [qrSession, setQrSession] = useState<QrLoginSession | null>(null);
  const [qrDataUrl, setQrDataUrl] = useState<string>("");
  const [qrHint, setQrHint] = useState<string>("");
  const [cookieSource, setCookieSource] = useState<string>("qishui");
  const [cookieText, setCookieText] = useState<string>("");
  const [djPrompt, setDjPrompt] = useState<string>(
    "优先从我网盘曲库挑选经典华语抒情与 R&B，再混搭几首风格相近的热歌，排 12 首适合夜晚放松听"
  );
  const [plugins, setPlugins] = useState<PluginMeta[]>([]);
  const [editingPlugin, setEditingPlugin] = useState<string>("apple");
  const [pluginCode, setPluginCode] = useState<string>("");
  const [diagReport, setDiagReport] = useState<string>("");

  const [busy, setBusy] = useState(false);
  const [toast, setToast] = useState<{ text: string; isError?: boolean } | null>(null);
  const toastTimer = useRef<number | null>(null);

  const flash = (text: string, isError = false) => {
    setToast({ text, isError });
    if (toastTimer.current) window.clearTimeout(toastTimer.current);
    toastTimer.current = window.setTimeout(() => setToast(null), isError ? 6500 : 2600);
  };

  const downloads = useDownloads(setCachedList, flash);
   const context = useContextMenu();

  const handleDragMouseDown = (e: React.MouseEvent<HTMLElement>) => {
    if (!isTauri() || e.target !== e.currentTarget || e.buttons !== 1) return;
    if (e.detail === 2) getCurrentWindow().toggleMaximize();
    else getCurrentWindow().startDragging();
  };

  const navigate = (next: Page) => {
    setShowLyrics(false);
    setShowQueue(false);
    setSuggest(false);
    if (next.tab === tab && next.tab !== "charts" && next.tab !== "playlist" && next.tab !== "collection") return;
    setHistory([...history.slice(0, histIdx + 1), next]);
    setHistIdx(histIdx + 1);
  };

  const refreshFavSet = async () => {
    const [fav, lists] = await Promise.all([api.getLocalPlaylist("favorites"), api.listLocalPlaylists()]);
    setFavorites(fav?.tracks || []);
    setLocalPlaylists(lists);
  };

  const loadConfig = async () => {
    setConfigError("");
    try {
      const cfg = await api.getConfig();
      setConfig(cfg);
      setLocalDirInput(cfg.local_dirs.join("\n"));
      if (cfg.alist_mode === "startup") {
        api.alistService(true).catch(e => setFailure({ message: `Alist 启动失败：${e}` }));
      }
    } catch (err) { setConfigError(String(err)); }
  };

  const loadHome = async () => {
    setHomeLoading(true);
    try {
      const tops = await api.listToplists();
      setToplists(tops);
      for (const top of [tops.find(t => t.id === "chart:cn"), tops.find(t => t.source === "netease"), tops.find(t => t.source === "qq")]) {
        if (!top) continue;
        const list = await api.resolvePlaylist(top.source, top.id).catch(() => null);
        if (list?.tracks.length) {
          setHomeTitle(top.name);
          setHomeTracks(list.tracks);
          return;
        }
      }
      setHomeTracks([]);
    } catch (err) {
      flash(String(err), true);
    } finally { setHomeLoading(false); }
  };

  useEffect(() => {
    const error = (e: unknown) => flash(String(e), true);
    loadConfig();
    api.listLoggedInSources().then(setLoggedSources).catch(error);
    api.listPlugins().then(setPlugins).catch(error);
    void refreshIndex();
    api.listOfflineCache().then(setCachedList).catch(error);
    refreshFavSet().catch(error);
    loadHome();
    if (!isTauri()) return;
    const listener = listen<string>("playback-error", e => setFailure({ message: e.payload }));
    const scanned = listen("alist-indexed", () => {
      setScanRevision(n => n + 1);
      void refreshIndex();
    });
    const onPrefError = (e: Event) => error((e as CustomEvent).detail);
    window.addEventListener("preference-error", onPrefError);
    let stopped = false;
    let startup = true;
    let sequence = 0;
    const sync = async () => {
      const id = ++sequence;
      try {
        const status = await api.getPlayerStatus();
        if (stopped || id !== sequence) return;
        setPlayer(status);
        if (startup && profile.prefs.options.autoPlay === 1 && status.current_track &&
            !status.active_source && !status.loading && request.current === 0) {
          void control("resume");
        }
        startup = false;
      } catch (err) { if (!stopped) error(err); }
    };
    const changes = listen("player-changed", sync);
    changes.then(() => { if (!stopped) void sync(); }).catch(error);
    return () => {
      stopped = true;
      changes.then(unlisten => unlisten());
      if (toastTimer.current) window.clearTimeout(toastTimer.current);
      listener.then(unlisten => unlisten());
      scanned.then(unlisten => unlisten());
      window.removeEventListener("preference-error", onPrefError);
    };
  }, []);

  const current = player.current_track;
  const currentKey = current ? keyOf(current) : "";
  const switching = pending && keyOf(pending) !== currentKey;
  const playhead = pending || seeking !== null ? {
    ...player,
    duration_sec: switching ? pending.duration_sec : player.duration_sec,
    position_sec: seeking ?? player.pending_seek_sec ?? (switching ? 0 : player.position_sec),
  } : player;
  useEffect(() => {
    if (!current || !player.active_source) return;
    setFailure(null);
    if (recordRecent) setRecent(prev => [current, ...prev.filter(t => keyOf(t) !== currentKey)].slice(0, 100));
    api.listOfflineCache().then(setCachedList).catch(err => flash(String(err), true));
  }, [currentKey, player.active_source, player.quality]);
  useEffect(() => {
    if (!current || !recordRecent) return;
    setRecent(prev => prev[0] && keyOf(prev[0]) === currentKey && prev[0].cover_url !== current.cover_url ? [current, ...prev.slice(1)] : prev);
  }, [currentKey, current?.cover_url]);
  useEffect(() => {
    if (!isTauri() || (recent === profile.history.recent && searchHistory === profile.history.searches &&
        following === profile.history.following && blocked === profile.history.blocked)) return;
    api.saveHistory({ recent, searches: searchHistory, following, blocked })
      .catch(e => flash(`无法保存本机记录：${e}`, true));
  }, [recent, searchHistory, following, blocked]);
  useEffect(() => {
    stage.current?.scrollTo(0, 0);
    setShowQueue(false);
    setShowLyrics(false);
  }, [histIdx]);
  useEffect(() => {
    if (picker) { setPlaylistName(picker.rename?.name || ""); dialog.current?.showModal(); }
  }, [picker]);

  useEffect(() => {
    if (tab !== "studio" || settings !== "account") return;
    let stale = false;
    setLoginStatus({});
    for (const source of loggedSources) {
      if (!["qq", "netease", "bilibili"].includes(source)) continue;
      api.checkLogin(source).catch(() => null).then(valid => {
        if (stale) return;
        const status = valid === null ? "暂时无法验证" : valid ? "登录有效" : "登录已失效，请重新授权";
        setLoginStatus(prev => ({ ...prev, [source]: status }));
      });
    }
    return () => { stale = true; };
  }, [tab, settings, loggedSources]);

  useEffect(() => {
    if (!qrSession) return;
    const timer = window.setInterval(async () => {
      try {
        const res = await api.qrLoginPoll(qrSession.source, qrSession.key);
        if (res.status === "waiting") setQrHint("请使用手机 App 扫码");
        if (res.status === "scanned") setQrHint("已扫码，请在手机端确认授权");
        if (res.status === "authorized") {
          setQrSession(null);
          setLoggedSources(await api.listLoggedInSources());
          flash(`已保存${SOURCE_LABELS[qrSession.source] || qrSession.source}登录凭据`);
        }
        if (res.status === "expired") {
          flash(res.message, true);
          setQrSession(null);
        }
      } catch (e) {
        setQrHint(String(e));
      }
    }, 2000);
    return () => window.clearInterval(timer);
  }, [qrSession]);

  useEffect(() => {
    let stale = false;
    const error = (e: unknown) => { if (!stale) flash(String(e), true); };
    if (tab === "studio" && settings === "plugins") {
      api.readPlugin(editingPlugin).then(code => { if (!stale) setPluginCode(code); }).catch(error);
    } else if (selectedLocalPlId) {
      setLocalView(null);
      api.getLocalPlaylist(selectedLocalPlId).then(pl => { if (!stale) setLocalView(pl); }).catch(error);
    } else if (tab === "cache") {
      api.listOfflineCache().then(items => { if (!stale) setCachedList(items); }).catch(error);
    }
    return () => { stale = true; };
  }, [tab, editingPlugin, settings, selectedLocalPlId]);

  const openChart = async (source: string, id: string) => {
    setBusy(true);
    try {
      const chart = await api.resolvePlaylist(source, id);
      navigate({ tab: "charts", chart });
    } catch (err) { flash(String(err), true); }
    finally { setBusy(false); }
  };

  const search = async (text: string, platform: string) => {
    const q = text.trim();
    if (!q) { searchInput.current?.focus(); return; }
    setSuggest(false);
    const collection = collectionSource(q);
    if (collection) return openChart(collection, q);
    const shared = shareSource(q);
    if (shared) platform = shared;
    else if (/^https?:\/\//i.test(q)) return flash("无法识别此分享链接，请粘贴完整的单曲、歌单或专辑链接", true);
    setQuery(q);
    if (recordSearches && !shared) setSearchHistory(prev => [q, ...prev.filter(s => s !== q)].slice(0, 12));
    setSearchKind("track");
    const id = ++searchId.current;
    setFailure(null);
    navigate({ tab: "search" });
    stage.current?.scrollTo(0, 0);
    setSourceFilter(platform);
    setSearched(q);
    setGroups([]);
    setSearchError("");
    setSearching(true);
    try {
      const filter = platform === "all" ? undefined : platform === "cloud" ? ["alist", "local"] : [platform];
      const result = await api.searchUnified(q, filter);
      if (id === searchId.current) setGroups(result);
    } catch (err) {
      if (id === searchId.current) setSearchError(String(err));
    } finally { if (id === searchId.current) setSearching(false); }
  };

  const results = useMemo(() => groups.map(g => g.primary), [groups]);
  const selectPlatform = (id: string) => {
    if (searched && (!shareSource(searched) || id === sourceFilter)) return search(searched, id);
    // Do not broadcast a URL or its sharing parameters to other providers.
    const title = results[0]?.title;
    if (title && !episodes[sourceFilter]) return search(title, id);
    ++searchId.current;
    setSourceFilter(id);
    setSearching(false);
    setGroups([]);
    setSearchError("");
    setSearched("");
    if (searched) setQuery("");
    searchInput.current?.focus();
  };
  const searchSources = useMemo(() => Object.fromEntries(groups.filter(g => g.alternatives.length).map(g => [keyOf(g.primary), g.alternatives])), [groups]);
  const alternatives = page.tab === "collection" ? page.sources || {} : tab === "search" ? searchSources : {};
  const cachedTracks = useMemo(() => cachedList.map(c => c.track), [cachedList]);
  const cache = useMemo(() => new Map(cachedList.map(entry => [entry.track_key, entry])), [cachedList]);
  const downloaded = useMemo(() => cachedList.filter(e => e.downloaded).map(e => e.track), [cachedList]);
  const pool = useMemo(() => {
    const online = (t: Track) => t.source !== "local" && t.source !== "alist";
    return [...indexed, ...cachedTracks, ...favorites.filter(online), ...recent.filter(online), ...homeTracks];
  }, [indexed, cachedTracks, favorites, recent, homeTracks]);
  const today = new Date().setHours(0, 0, 0, 0);
  const daily = useMemo(() => mixTracks(pool, favorites, recent, following, today, blocked), [pool, favorites, recent, following, today, blocked]);
  const library = page.tab === "collection" ? page.tracks : tab === "recent" ? recent : tab === "cache" ? (downloadOnly ? downloaded : cachedTracks) : viewedPlaylist?.tracks || [];
  const resultGroups = useMemo(() => searchKind === "track" ? [] : groupTracks(results, searchKind), [results, searchKind]);
  const browse = (kind: GroupBy, track: Track, from: Track[]) => {
    const tracks = from.filter(t => t[kind] === track[kind] && (kind === "artist" || t.artist === track.artist));
    navigate({ tab: "collection", kind, name: track[kind], tracks, sources: alternatives });
  };
  const radio = () => {
    if (!pool.length) { flash("先导入音乐、收藏歌曲或加载榜单，再开启私人电台"); return; }
    const tracks = mixTracks(pool, favorites, recent, following, Math.floor(Math.random() * 2 ** 32), blocked);
    if (!tracks.length) return flash("没有可推荐的歌曲，可在设置中恢复歌手推荐");
    navigate({ tab: "collection", kind: "radio", name: "私人电台", tracks });
  };
  const follow = (artist: string) => setFollowing(prev => prev.includes(artist) ? prev.filter(a => a !== artist) : [artist, ...prev]);
  const toggleBlocked = (artist: string) => setBlocked(prev => prev.includes(artist) ? prev.filter(a => a !== artist) : [artist, ...prev]);
  const play = async (track: Track, options: PlayOptions) => {
    const id = ++request.current;
    setPending(track);
    setFailure(null);
    try {
      const [status, notice] = await api.playTrack(track, options);
      if (id !== request.current) return;
      setPlayer(status);
      if (notice && status.active_source) {
        const source = SOURCE_LABELS[status.active_source] || status.active_source;
        flash(`${notice}。正在播放：${source}${status.cached_offline && status.active_source !== "local" ? "（缓存）" : ""}`, true);
      }
    } catch (err) {
      if (id === request.current) setFailure({ message: String(err), retry: () => play(track, options) });
    } finally { if (id === request.current) setPending(null); }
  };

  const playList = (tracks: Track[], index?: number, preferred?: Track) => {
    if (index !== undefined && webOnly(tracks[index])) return openWeb(tracks[index], true);
    const { queue, queueIndex } = playbackQueue(tracks, index);
    const track = queue[queueIndex];
    if (!track) return flash("这些节目仅支持官网收听，请双击单个节目打开");
    if (!preferred && tab === "search" && sourceFilter === track.source && !catalogOnly(track.source) && !standalone(track.source)) preferred = track;
    if (index !== undefined && singleInsert && tab !== "search") {
      const key = keyOf(track);
      return play(track, { insert: true, preferred, alternatives: alternatives[key] && { [key]: alternatives[key] } });
    }
    return play(track, { queue, queueIndex, preferred, alternatives });
  };
  const control = async (action: string, value?: number) => {
    if (action === "volume" && (player.direct || (!player.volume && (pending || player.loading)))) {
      flash(player.direct ? "直通时只能静音，请用硬件调节音量。" : "正在加载，请稍后再取消静音。");
      return;
    }
    if (action === "mute") {
      if (player.volume) lastVolume.current = player.volume;
      value = player.volume ? 0 : lastVolume.current;
      action = "volume";
    }
    if (action === "toggle" && !current) {
      const list = tab === "search" ? results : tab === "cloud" ? cloudTracks.current : tab === "home" ? daily : library;
      if (!list.length) { searchInput.current?.focus(); flash("请先选择一首歌曲"); return; }
      return playList(list);
    }
    const changing = ["next", "prev", "stop"].includes(action);
    if (changing) { request.current++; setPending(null); setFailure(null); }
    const id = request.current;
    const seek = action === "seek" ? ++seekSequence.current : null;
    if (seek !== null) setSeeking(value ?? null);
    const latest = () => id === request.current && (seek === null || seek === seekSequence.current);
    try {
      const status = await api.playerControl(action, value);
      if (latest()) setPlayer(status);
    } catch (err) {
      if (latest()) setFailure({ message: String(err), retry: () => control(action, value) });
    } finally {
      if (seek === seekSequence.current) setSeeking(null);
    }
  };
  const loop = async (range: [number, number] | null) => {
    const id = request.current;
    try {
      const status = await api.setLoop(currentKey, range);
      if (request.current === id) setPlayer(status);
    } catch (e) { flash(String(e), true); }
  };
  const changeQuality = async (quality: Quality) => {
    if (!config) return;
    try {
      await api.setQuality(quality);
      setConfig(prev => prev && { ...prev, preferred_quality: quality });
      if (current && player.active_source && !standalone(current.source) && !["local", "alist"].includes(player.active_source)) {
        await play(current, { refresh: true });
      } else flash("首选音质已保存，将用于在线歌曲");
    } catch (err) { flash(String(err), true); }
  };

  const changeVolume = (up: boolean) => control("volume", Math.max(0, Math.min(1, player.volume + (up ? 0.05 : -0.05))));
  useGlobalShortcuts(flash, async action => {
    if (action === "main") {
      const win = getCurrentWindow();
      if (await win.isVisible() && !await win.isMinimized()) await win.hide();
      else await api.showMain();
    } else if (action === "lyrics") showDesktop(desktopVisible ? 0 : 1);
    else if (action === "like") { if (current && !player.loading) await toggleFav(current); }
    else if (action === "louder" || action === "quieter") await changeVolume(action === "louder");
    else if (action === "toggle" || action === "prev" || action === "next") await control(action);
  });

  useWindowKeydown(e => {
       if (picker || context.menu || e.isComposing || e.repeat || document.querySelector("dialog[open]")) return;
       if (inspection) {
         if (e.key === "Escape") setInspection(null);
         return;
       }
      if (e.altKey) {
        if (e.ctrlKey && e.code === "KeyL") {
          e.preventDefault();
          if (!desktopVisible) showDesktop(1);
          lockDesktop(desktopVisible && desktopLocked ? 0 : 1);
        }
        return;
      }
      if (e.key === "Escape") { setSuggest(false); setShowQueue(false); setShowLyrics(false); setFailure(null); return; }
      if (isTauri() && e.ctrlKey && e.key.toLowerCase() === "m") { e.preventDefault(); toggleMini(); return; }
      if (e.ctrlKey && e.key.toLowerCase() === "k") {
        e.preventDefault(); setShowLyrics(false); setShowQueue(false); searchInput.current?.select(); return;
      }
      if ((e.target as HTMLElement).matches("input,textarea,select,[contenteditable]")) return;
      if (e.code === "Space" && !(e.target as HTMLElement).closest("button")) control("toggle");
      else if (e.ctrlKey && (e.key === "ArrowLeft" || e.key === "ArrowRight")) {
        const forward = e.key === "ArrowRight";
        if (!e.shiftKey) control(forward ? "next" : "prev");
        else if (pending || current) control("seek", playhead.position_sec + (forward ? 5 : -5));
      }
      else if (e.ctrlKey && e.key.toLowerCase() === "l") setShowLyrics(v => !v);
      else if (e.ctrlKey && (e.key === "ArrowUp" || e.key === "ArrowDown")) changeVolume(e.key === "ArrowUp");
      else if (e.ctrlKey && e.key.toLowerCase() === "d" && current) toggleFav(current);
      else return;
      e.preventDefault();
  });

  const changePlaylist = async (id: string, tracks: Track[], remove = false) => {
    try {
      const count = remove ? await api.removeFromPlaylist(id, tracks.map(keyOf)) : await api.addToPlaylist(id, tracks);
      if (id === selectedLocalPlId) setLocalView(await api.getLocalPlaylist(id));
      if (id === "favorites") setCachedList(await api.listOfflineCache());
      await refreshFavSet();
      dialog.current?.close();
      flash(remove ? (id === "favorites" ? "已取消喜欢" : "已从歌单移除") :
        count === 0 ? "歌曲已在歌单中" : id === "favorites" ? "已加入我喜欢" : `已添加 ${count} 首到歌单`);
    } catch (err) { flash(String(err), true); }
  };
  const toggleFav = (t: Track) => changePlaylist("favorites", [t], favKeys.has(keyOf(t)));
  const { mini, toggle: toggleMini } = useMiniPlayer(playhead, pending, lyrics, favKeys, failure?.message,
    control, toggleFav, (track, queueIndex) => play(track, { queueIndex }), message => flash(message, true));
  const countingDown = !!player.sleep_remaining_sec;
  useEffect(() => {
    if (!isTauri() || (!player.playing && !countingDown)) return;
    let timer: number;
    let stopped = false;
    let reading = false;
    const tick = async () => {
      if (reading || (document.hidden && !mini)) return;
      reading = true;
      try {
        const seek = seekSequence.current;
        const [position_sec, sleep_remaining_sec] = await api.playerProgress();
        if (!stopped && seek === seekSequence.current) setPlayer(prev => prev.position_sec === position_sec && prev.sleep_remaining_sec === sleep_remaining_sec
          ? prev : { ...prev, position_sec, sleep_remaining_sec });
      } catch (err) { if (!stopped) flash(String(err), true); }
      reading = false;
      if (!stopped && (!document.hidden || mini)) timer = window.setTimeout(tick, player.playing ? 500 : 1000);
    };
    const visibility = () => { window.clearTimeout(timer); void tick(); };
    document.addEventListener("visibilitychange", visibility);
    void tick();
    return () => {
      stopped = true;
      window.clearTimeout(timer);
      document.removeEventListener("visibilitychange", visibility);
    };
  }, [currentKey, player.playing, countingDown, mini]);
  const deletePlaylist = async (pl: Playlist) => {
    if (!window.confirm(`删除歌单《${pl.name}》？其中的 ${pl.track_count} 首歌曲不会从本地或其他歌单删除。`)) return;
    try {
      await api.deletePlaylist(pl.id);
      setHistory(prev => prev.map(p => p.tab === "playlist" && p.id === pl.id ? { tab: "home" } : p));
       if (selectedLocalPlId === pl.id) setLocalView(null);
       await refreshFavSet();
       flash("已删除歌单");
    } catch (err) { flash(String(err), true); }
  };
  const refreshIndex = () => api.recommendationIndex().then(setIndexed).catch(e => flash(String(e), true));

  const handleStartQr = async (source: string) => {
    setBusy(true);
    try {
      const sess = await api.qrLoginCreate(source);
      setQrSession(sess);
      setQrHint("请使用手机客户端扫码登录");
      if (sess.qr_image_base64) {
        setQrDataUrl(sess.qr_image_base64);
      } else if (sess.qr_url) {
        setQrDataUrl(await QRCode.toDataURL(sess.qr_url, { width: 200, margin: 1 }));
      }
    } catch (err) {
      flash(String(err), true);
    } finally {
      setBusy(false);
    }
  };

  const handleSaveConfig = async (section: "alist" | "local" | "dj") => {
    if (!config) return;
    const updated = section === "local"
      ? { ...config, local_dirs: localDirInput.split(/\r?\n/).map(s => s.trim()).filter(Boolean) }
      : config;
    await api.saveConfig(section, updated);
    if (section === "dj") flash("设置已保存");
  };

  function configToggle(key: "online_first" | "prefer_mp3", label: string, description: string) {
    if (!config) return null;
    return <label className="setting-line">
      <span>{label}<span className="view-sub">{description}</span></span>
      <input type="checkbox" role="switch" disabled={busy} checked={config[key]} onChange={async e => {
        const value = e.target.checked;
        setBusy(true);
        try {
          await api.saveConfig(key, { ...config, [key]: value });
          setConfig(prev => prev && { ...prev, [key]: value });
        } catch (err) { flash(`设置未保存：${err}`, true); }
        finally { setBusy(false); }
      }} />
    </label>;
  }

  const handleAlist = async (action: "check" | "start" | "browse") => {
    setBusy(true);
    try {
      await handleSaveConfig("alist");
      await refreshIndex();
      if (action === "browse") setCloudView("folders");
      else flash(await api.alistService(action === "start"));
    } catch (e) { flash(String(e), true); }
    finally { setBusy(false); }
  };

  const updateLogin = async (action: () => Promise<void>, message: string) => {
    setBusy(true);
    try {
      await action();
      setLoggedSources(await api.listLoggedInSources());
      flash(message);
    } catch (e) { flash(String(e), true); }
    finally { setBusy(false); }
  };

   const favoriteList = localPlaylists.find(p => p.id === "favorites");
   const favoriteCount = favoriteList?.track_count || 0;
   const customPlaylists = localPlaylists.filter(p => p.id !== "favorites");
   async function playNext(t: Track) {
     if (!player.queue.length) return playList([t]);
     try {
       setPlayer(await api.queueNext(t, alternatives[keyOf(t)] || []));
       flash(`下一首播放《${t.title}》`);
     } catch (e) { flash(String(e), true); }
   }
   function copyText(text: string) {
     navigator.clipboard.writeText(text).then(() => flash("已复制"), e => flash(`复制失败：${e}`, true));
   }
   const openWeb = (track: Track | null, browser = false) =>
     api.openWebPlayer(track, browser).catch(e => flash(String(e), true));
   function songMenu(e: React.MouseEvent, list: Track[], index: number, origin: "list" | "queue" | "dock" = "list") {
     const t = list[index];
     const key = keyOf(t);
     const queued = origin === "queue";
     const inList = origin === "list";
     const active = origin === "dock" || (queued && index === player.queue_index);
     const offline = inList && tab === "cache";
     const liked = favKeys.has(key);
     const downloaded = cache.get(key)?.downloaded;
     const sources = [t, ...(alternatives[key] || [])];
     const apple = sources.find(s => s.source === "apple");
     const external = webOnly(t);
     const nextIndex = player.queue_index + (index > player.queue_index ? 1 : 0);
     context.open(e, [
       { text: external ? "在官网收听" : active && player.playing ? "暂停" : "播放", run: () => active ? control("toggle") : queued ? play(t, { queueIndex: index }) : playList(list, index) },
       !external && !active && { text: "下一首播放", disabled: player.loading || (queued && index === nextIndex),
         run: () => queued ? api.moveQueued(index, nextIndex).then(setPlayer).catch(e => flash(String(e), true)) : playNext(t) },
       active && { text: "查看歌词", run: () => { setShowQueue(false); setShowLyrics(true); } },
       { text: "检测音源", run: () => setInspection(sources) },
       !!apple && { text: "在 Apple Music 网页版打开", run: () => openWeb(apple) },
       !!apple && { text: "在系统浏览器打开 Apple Music", run: () => openWeb(apple, true) },
       !external && t.source !== "apple" && hasWebPlayer(t.source) &&
         { text: `在 ${t.source === "gdstudio" ? "网易云" : SOURCE_LABELS[t.source]} 官网打开`, run: () => openWeb(t, true) },
       null,
       { text: liked ? "取消喜欢" : "喜欢", run: () => toggleFav(t) },
       { text: "添加到歌单…", run: () => setPicker({ tracks: [t] }) },
       supportsDownload(t.source) && { text: downloaded ? "已下载" : catalogOnly(t.source) ? "匹配其他音源并下载" : "下载到本机", disabled: downloaded, run: () => downloads.enqueue([t], alternatives) },
       null,
       !!t.artist && { text: "查看歌手", run: () => browse("artist", t, list) },
       !!t.album && { text: "查看专辑", run: () => browse("album", t, list) },
       { text: "复制歌曲信息", run: () => copyText([t.title, t.artist, t.album].filter(Boolean).join(" - ")) },
       queued && !active && { text: "移出队列", disabled: player.loading, danger: true, run: () => control("remove", index) },
       inList && !!selectedLocalPlId && selectedLocalPlId !== "favorites" && { text: "从歌单移除", danger: true, run: () => changePlaylist(selectedLocalPlId, [t], true) },
       offline && { text: "删除离线文件…", danger: true, run: () => downloads.remove(t) },
     ]);
   }
   function playlistMenu(e: React.MouseEvent, list: Playlist | TopList, local: boolean) {
     const custom = local && "tracks" in list && list.id !== "favorites" ? list : null;
     const empty = local && "track_count" in list && !list.track_count;
     async function withTracks(action: (tracks: Track[]) => void) {
       try {
         const playlist = local ? await api.getLocalPlaylist(list.id)
           : "tracks" in list ? list : await api.resolvePlaylist(list.source, list.id);
         if (!playlist?.tracks.length) return flash("歌单中没有歌曲");
         action(playlist.tracks);
       } catch (err) { flash(String(err), true); }
     }
     context.open(e, [
       { text: "打开歌单", run: () => local ? navigate({ tab: "playlist", id: list.id }) : openChart(list.source, list.id) },
       { text: "播放全部", disabled: empty, run: () => withTracks(tracks => playList(tracks)) },
       { text: local ? "添加到其他歌单…" : "收藏到歌单…", disabled: empty, run: () => withTracks(tracks => setPicker({ tracks })) },
       { text: "复制歌单名称", run: () => copyText(list.name) },
       null,
       { text: "新建歌单…", run: () => setPicker({}) },
       !!custom && { text: "重命名…", run: () => setPicker({ rename: custom }) },
       !!custom && { text: "删除歌单…", danger: true, run: () => deletePlaylist(custom) },
     ]);
   }
  const renderSongRows = (tracks: Track[], removablePlId?: string, loadPage?: () => void, libraryFilter?: React.ComponentProps<typeof TrackList>["libraryFilter"]) => (
    <TrackList key={`${histIdx}:${tab}:${selectedLocalPlId}:${downloadOnly}`} tracks={tracks} alternatives={alternatives}
      cache={cache} offline={tab === "cache"} player={player} pending={pending} likes={favKeys}
      libraryFilter={libraryFilter} loadPage={loadPage} cloudList={tab === "cloud" ? cloudTracks : undefined}
      play={playList} like={toggleFav} browse={browse} pick={tracks => setPicker({ tracks })}
      download={tracks => downloads.enqueue(tracks, alternatives)} erase={downloads.remove}
      remove={removablePlId ? items => changePlaylist(removablePlId, items, true) : undefined}
       next={playNext} songMenu={songMenu} />
  );
  const renderCloud: React.ComponentProps<typeof CloudBrowser>["render"] = (tracks, loadPage, filter) =>
    renderSongRows(tracks, undefined, loadPage, filter);
  const featured = daily;
  const suggestions = searchHistory.filter(q => q.toLowerCase().includes(query.trim().toLowerCase()));
  const artistPage = page.tab === "collection" && page.kind === "artist" ? page.name : "";
  const personal = following.length || favorites.length || recent.length;
  const openSettings = (section: typeof settings) => { setSettings(section); navigate({ tab: "studio" }); };
  useEffect(() => {
    if (!isTauri()) return;
    const subscription = listen("lyrics-settings", () => {
      openSettings("lyrics");
      stage.current?.scrollTo(0, 0);
    });
    return () => { subscription.then(off => off()); };
  }, [history, histIdx]);
  return (
     <div className="qq-shell" onContextMenu={e => {
       if ((e.target as Element).closest("input,textarea,select,dialog,[role=menu]")) return;
       context.open(e, [
         { text: "搜索音乐", run: () => { setShowQueue(false); setShowLyrics(false); searchInput.current?.select(); } },
         { text: "新建歌单…", run: () => setPicker({}) },
         { text: "播放队列", run: () => setShowQueue(true) },
         isTauri() && { text: mini ? "关闭迷你播放器" : "打开迷你播放器", run: toggleMini },
         isTauri() && { text: desktopVisible ? "隐藏桌面歌词" : "开启桌面歌词", run: () => showDesktop(desktopVisible ? 0 : 1) },
         null,
         { text: "设置", run: () => openSettings("general") },
       ]);
     }}>
       {context.menu}
      <aside className="qq-sidebar">
        <div className="brand" onMouseDown={handleDragMouseDown}><img src="/music1.svg" draggable={false} alt="" />Music1</div>
        <nav className="side-scroll">
          <button className={`side-item ${tab === "home" ? "active" : ""}`} onClick={() => navigate({ tab: "home" })}><Home size={17} />发现音乐</button>
          <button className={`side-item ${page.tab === "collection" && page.kind === "radio" ? "active" : ""}`} onClick={radio}><Radio size={17} />私人电台</button>
          <button className={`side-item ${tab === "charts" ? "active" : ""}`} onClick={() => navigate({ tab: "charts" })}><Compass size={17} />排行榜</button>
          <button className={`side-item ${tab === "studio" && settings === "dj" ? "active" : ""}`} onClick={() => openSettings("dj")}><Sparkles size={17} />AI 电台</button>
          <div className="side-section-head">我的音乐</div>
           <button className={`side-item ${selectedLocalPlId === "favorites" ? "active" : ""}`} onContextMenu={e => favoriteList && playlistMenu(e, favoriteList, true)} onClick={() => navigate({ tab: "playlist", id: "favorites" })}><Heart size={17} />我喜欢<span className="side-count">{favoriteCount}</span></button>
          <button className={`side-item ${tab === "recent" ? "active" : ""}`} onClick={() => navigate({ tab: "recent" })}><Clock3 size={17} />最近播放</button>
          <button className={`side-item ${tab === "following" ? "active" : ""}`} onClick={() => navigate({ tab: "following" })}><Users size={17} />关注歌手<span className="side-count">{following.length}</span></button>
          <button className={`side-item ${tab === "cloud" ? "active" : ""}`} onClick={() => navigate({ tab: "cloud" })}><Cloud size={17} />本地与网盘</button>
          <button className={`side-item ${tab === "cache" ? "active" : ""}`} onClick={() => navigate({ tab: "cache" })}><Download size={17} />下载管理<span className="side-count">{downloads.pending ? `${downloads.pending} 进行中` : downloaded.length}</span></button>
          <div className="side-section-head">自建歌单<button className="icon-btn" title="新建歌单" onClick={() => setPicker({})}><Plus size={16} /></button></div>
           {customPlaylists.map(pl => <button key={pl.id} className={`side-item ${selectedLocalPlId === pl.id ? "active" : ""}`} onContextMenu={e => playlistMenu(e, pl, true)} onClick={() => navigate({ tab: "playlist", id: pl.id })}>
            <Cover src={pl.cover_url} className="pl-thumb" size={13} /><span className="truncate">{pl.name}</span><span className="side-count">{pl.track_count}</span>
          </button>)}
        </nav>
        <div className="side-footer">
          <button className={`side-item ${tab === "studio" && settings !== "dj" ? "active" : ""}`} onClick={() => openSettings("general")}><Settings size={17} />设置</button>
          <button className="icon-btn" title={loggedSources.length ? `已保存 ${loggedSources.length} 个平台的登录凭据` : "平台授权（可选）"} onClick={() => openSettings("account")}><UserRound size={17} /></button>
        </div>
      </aside>
      <main className="qq-main">
        <header className="qq-titlebar" onMouseDown={handleDragMouseDown}>
          <button className="icon-btn" title="后退" disabled={!histIdx} onClick={() => setHistIdx(histIdx - 1)}><ChevronLeft size={19} /></button>
          <button className="icon-btn" title="前进" disabled={histIdx >= history.length - 1} onClick={() => setHistIdx(histIdx + 1)}><ChevronRight size={19} /></button>
          <form className="search-capsule" onBlur={e => { if (!e.currentTarget.contains(e.relatedTarget)) setSuggest(false); }}
            onSubmit={e => { e.preventDefault(); search(query, tab === "search" ? sourceFilter : "all"); }}>
            <button title="搜索" type="submit" className="icon-btn"><Search size={16} /></button>
            <input ref={searchInput} aria-label="搜索歌曲、歌手或歌单链接" autoComplete="off" value={query} onFocus={() => setSuggest(true)} onClick={() => setSuggest(true)} onChange={e => { setQuery(e.target.value); setSuggest(true); }} placeholder="搜索歌曲、歌手、节目或粘贴链接" />
            {query ? <button className="icon-btn" title="清空搜索" type="button" onClick={() => { setQuery(""); searchInput.current?.focus(); }}><X size={14} /></button> : <kbd>Ctrl K</kbd>}
            {suggest && suggestions.length > 0 && <div className="search-history">
              <div className="menu-heading"><strong>搜索历史</strong><button type="button" className="link-btn" onClick={() => setSearchHistory([])}>清空历史</button></div>
              {suggestions.map(q => <button className="menu-item" type="button" key={q} onClick={() => search(q, "all")}><Clock3 size={14} /><span className="truncate">{q}</span></button>)}
            </div>}
          </form>
          {busy && <Loader2 size={16} className="spin" aria-label="加载中" />}
          {isTauri() && <div className="win-controls">
            <button className={`icon-btn${mini ? " active" : ""}`} title={`${mini ? "关闭" : "打开"}迷你播放器 (Ctrl+M)`} aria-pressed={mini} onClick={toggleMini}><PictureInPicture2 size={17} /></button>
            <button className="icon-btn" title="最小化" onClick={() => getCurrentWindow().minimize()}><Minus size={15} /></button>
            <button className="icon-btn" title="最大化 / 还原" onClick={() => getCurrentWindow().toggleMaximize()}><Square size={12} /></button>
            <button className="icon-btn close" title={mini ? "隐藏主窗口，保留小窗" : exitOnClose ? "关闭并退出" : "最小化到托盘"} onClick={() => getCurrentWindow().close()}><X size={16} /></button>
          </div>}
        </header>
        <div className="stage-scroll" ref={stage}>
          {tab === "home" && <>
            <div className="view-head"><h1>发现音乐</h1><button className="icon-btn" title="刷新推荐" disabled={homeLoading} onClick={loadHome}><RefreshCw size={16} className={homeLoading ? "spin" : ""} /></button></div>
            {featured.length ? <>
               <div className="spotlight" onContextMenu={e => songMenu(e, featured, 0)}>
                <Cover src={featured[0].cover_url} className="spot-cover" size={56} />
                <div className="spot-copy">
                  <h2 className="truncate">{featured[0].title}</h2>
                  <p className="truncate">{featured[0].artist} · {featured[0].album || SOURCE_LABELS[featured[0].source]}</p>
                  <div className="button-row">
                    <button className="qq-btn primary" onClick={() => playList(featured)}><Play size={15} fill="currentColor" />立即播放</button>
                    <button className="qq-btn" onClick={() => toggleFav(featured[0])}><Heart size={15} fill={favKeys.has(keyOf(featured[0])) ? "currentColor" : "none"} />{favKeys.has(keyOf(featured[0])) ? "已喜欢" : "喜欢"}</button>
                  </div>
                </div>
                {featured[0].cover_url && <img className="spot-backdrop" src={featured[0].cover_url} alt="" referrerPolicy="no-referrer" />}
              </div>
              <div className="section-title-row">
                <div><h2>每日推荐</h2><p className="view-sub">{personal ? "根据本机收藏、关注和最近播放挑选" : "从曲库和热歌榜挑选，喜欢歌曲后推荐更贴合你的口味"}</p></div>
                <button className="link-btn" onClick={() => navigate({ tab: "collection", kind: "daily", name: "每日推荐", tracks: daily })}>查看全部 {daily.length} 首<ChevronRight size={15} /></button>
              </div>
              <div className="tri-song-grid">{daily.slice(0, 9).map((t, i) =>
                 <button key={keyOf(t)} className="mini-song-card" onContextMenu={e => songMenu(e, daily, i)} onClick={() => playList(daily, i)}>
                  <Cover src={t.cover_url} className="mini-cover" />
                  <div className="mini-info"><div className="mini-title">{t.title}</div><div className="mini-artist">{t.artist}</div></div>
                </button>)}</div>
              {!!homeTracks.length && <>
                <div className="section-title-row chart-heading"><h2>{homeTitle}</h2>
                  <button className="link-btn" onClick={() => navigate({ tab: "charts" })}>更多榜单<ChevronRight size={15} /></button>
                </div>
                <div className="tri-song-grid">{homeTracks.slice(0, 6).map((t, i) =>
                   <button key={keyOf(t)} className="mini-song-card" onContextMenu={e => songMenu(e, homeTracks, i)} onClick={() => playList(homeTracks, i)}>
                    <span className="chart-rank tabular">{String(i + 1).padStart(2, "0")}</span>
                    <div className="mini-info"><div className="mini-title">{t.title}</div><div className="mini-artist">{t.artist}</div></div>
                  </button>)}</div>
              </>}
            </> : <div className="empty-placeholder">
              {homeLoading ? "正在加载榜单…" : <><strong>暂时无法加载在线推荐</strong><p>可以搜索歌曲，或从本地音乐开始收听。</p>
                <div className="button-row"><button className="qq-btn primary" onClick={() => navigate({ tab: "cloud" })}>导入本地音乐</button><button className="qq-btn" onClick={loadHome}>重新加载</button></div></>}
            </div>}
          </>}

          {tab === "following" && <>
            <div className="view-head"><h1>关注歌手</h1></div>
            {following.length ? <div className="charts-wall">{following.map(artist => <div key={artist} className="button-row followed">
              <button className="mini-song-card" onClick={() => search(artist, "all")}><UserRound size={18} /><span className="truncate">{artist}</span></button>
              <button className="link-btn" onClick={() => follow(artist)}>取消关注</button>
            </div>)}</div> : <div className="empty-placeholder">点击歌曲下方的歌手名，进入歌手页后可关注。<button className="qq-btn" onClick={() => searchInput.current?.focus()}>搜索歌手</button></div>}
          </>}

          {page.tab === "charts" && !page.chart && <>
            <div className="view-head"><h1>排行榜</h1><button className="icon-btn" title="刷新榜单" disabled={homeLoading} onClick={loadHome}><RefreshCw size={16} /></button></div>
            {!toplists.length && <div className="empty-placeholder">{homeLoading ? "正在获取榜单…" : "暂无可用榜单，请检查网络后刷新"}</div>}
            <div className="charts-wall">{toplists.map(top => (
               <button key={`${top.source}:${top.id}`} className="chart-card" disabled={busy} onContextMenu={e => playlistMenu(e, top, false)} onClick={() => openChart(top.source, top.id)}>
                <Cover className="mini-cover" src={top.cover_url} /><div className="mini-info"><div className="mini-title">{top.name}</div><div className="mini-artist">{SOURCE_LABELS[top.source]} · {top.update_frequency || "实时"}</div></div>
                <ChevronRight size={16} />
              </button>
            ))}</div>
          </>}

          {tab === "search" && <>
            <div className="view-head">
              <div className="mini-info"><h1 className="truncate">{!searched || shareSource(searched) ? filters[sourceFilter] : `“${searched}” 的搜索结果`}</h1>
                <p className="view-sub">{!searched ? "请输入关键词或粘贴链接" : searching ? "查询中…" : searchError ? "搜索未完成" : `${results.length} ${episodes[sourceFilter] ? "项" : "首"} · ${
                  episodes[sourceFilter] ? "仅使用原平台音频，标注「官网」的节目双击在浏览器收听" :
                  archives[sourceFilter] ? "仅播放原始音频，右键可查看来源和授权说明" :
                  indexes[sourceFilter] ? `${sourceFilter === "htqyy" ? "明文 HTTP 搜索" : "第三方索引"}，播放和下载时匹配其他音源` :
                  catalogOnly(sourceFilter) ? `${filters[sourceFilter]} 提供曲目信息，播放时匹配其他音源，右键可打开官网` :
                  sourceFilter === "fivesing" ? "5sing 搜索使用明文 HTTP，音频使用 HTTPS" :
                  sourceFilter === "joox" ? "JOOX 直接播放需合作方凭据，右键可打开官网" :
                  sourceFilter === "qishui" ? "汽水只提供试听时，自动匹配其他完整音源" :
                  sourceFilter === "qq" ? "优先尝试 QQ 音乐，完整播放权限以平台返回为准" :
                  sourceFilter === "cloud" ? "仅搜索已索引的本地与网盘歌曲" :
                  "双击自动选源，点击平台优先播放，右键可检测音源"}`}</p>
              </div>
              {!episodes[sourceFilter] && <div className="button-row result-kind">{(["track", "artist", "album"] as const).map(kind => <button className="qq-btn" key={kind} aria-pressed={searchKind === kind} onClick={() => setSearchKind(kind)}>{{ track: "单曲", artist: "歌手", album: "专辑" }[kind]}</button>)}</div>}
            </div>
            <div className="qq-tabs source-tabs">
              {mainFilters.map(id => (
                <button key={id} className={`qq-tab ${sourceFilter === id ? "active" : ""}`} aria-pressed={id === sourceFilter} onClick={() => selectPlatform(id)}>{filters[id]}</button>
              ))}
              <select aria-label="更多音源" value={mainFilters.includes(sourceFilter) ? "" : sourceFilter} onChange={e => selectPlatform(e.target.value)}>
                <option value="" disabled>更多音源</option>
                {Object.entries(moreFilters).map(([label, ids]) => <optgroup key={label} label={label}>
                  {ids.map(id => <option key={id} value={id}>{filters[id]}{(id === "fivesing" || id === "htqyy") && "（明文 HTTP）"}</option>)}
                </optgroup>)}
              </select>
            </div>
            {results.length ? (searchKind === "track" ? renderSongRows(results) : resultGroups.length ? <div className="charts-wall">
              {resultGroups.map(items => {
                const t = items[0];
                return <button className="chart-card" key={keyOf(t)} onClick={() => browse(searchKind, t, results)}>
                  <Cover className="mini-cover" src={t.cover_url} />
                  <div className="mini-info"><div className="mini-title">{t[searchKind]}</div><div className="mini-artist">{searchKind === "album" && `${t.artist} · `}匹配 {items.length} 首</div></div>
                  <ChevronRight size={15} />
                </button>;
              })}
            </div> : <div className="empty-placeholder">这些歌曲暂无{searchKind === "artist" ? "歌手" : "专辑"}信息</div>) : <div className="empty-placeholder" role="status">
              {searching ? <><Loader2 size={20} className="spin" />正在搜索…</> : <>{searchError || searchHints[sourceFilter] || (searched ? "没有找到匹配内容，请更换关键词或平台" : "在顶部输入关键词开始搜索")}
                <div className="button-row">
                  {searched && <button className="qq-btn" onClick={() => search(searched, sourceFilter)}>重新搜索</button>}
                  {searchError && credentialHints[sourceFilter] && <button className="qq-btn" onClick={() => {
                    setCookieSource(sourceFilter); setCookieText(""); openSettings("account");
                  }}>平台授权</button>}
                  {sourceFilter !== "all" && searched && <button className="qq-btn primary" onClick={() => selectPlatform("all")}>搜索全部平台</button>}
                </div></>}
            </div>}
          </>}

          {(tab === "playlist" || (tab === "charts" && viewedPlaylist) || tab === "recent" || tab === "cache" || page.tab === "collection") && <>
             <div className="view-head" onContextMenu={e => viewedPlaylist && playlistMenu(e, viewedPlaylist, !!selectedLocalPlId)}>
               <div className="mini-info">
                 <h1 className="truncate">{page.tab === "collection" ? page.name : tab === "recent" ? "最近播放" : tab === "cache" ? "下载管理" : viewedPlaylist?.name || "我的歌单"}</h1>
                <p className="view-sub">{library.length} 首{tab === "cache" ? ` · 共占用 ${(cachedList.reduce((n, e) => n + e.size_bytes, 0) / 1048576).toFixed(1)} MB，下载和收藏文件不会自动清理` :
                  tab === "recent" ? " · 仅保存在此设备，最多 100 首" : page.tab === "collection" ?
                  ({ artist: " · 当前列表中的作品", album: ` · ${library[0]?.artist || "未知歌手"} · 当前列表中的曲目`, daily: " · 每日更新", radio: " · 根据本机收藏、收听记录和曲库混合选歌" })[page.kind] : ""}</p>
              </div>
              {artistPage && <button className="qq-btn" onClick={() => follow(artistPage)}>{following.includes(artistPage) ? "取消关注" : "关注歌手"}</button>}
              {artistPage && <button className="qq-btn" onClick={() => toggleBlocked(artistPage)}>{blocked.includes(artistPage) ? "恢复推荐" : "不再推荐"}</button>}
              {tab === "cache" && <button className="qq-btn" onClick={() => openSettings("storage")}><Settings size={15} />缓存设置</button>}
              {page.tab === "collection" && (page.kind === "artist" || page.kind === "album") && <button className="qq-btn" onClick={() => search(page.name, "all")}><Search size={14} />搜索更多</button>}
              {page.tab === "collection" && page.kind === "radio" && <button className="qq-btn" onClick={radio}><RefreshCw size={14} />换一批</button>}
              {tab === "recent" && library.length > 0 && <button className="qq-btn" onClick={() => { if (window.confirm("清空最近播放记录？歌曲文件不会被删除。")) setRecent([]); }}>清空记录</button>}
              {selectedLocalPlId && selectedLocalPlId !== "favorites" && viewedPlaylist && <>
                <button className="qq-btn" onClick={() => setPicker({ rename: viewedPlaylist })}><Pencil size={14} />重命名</button>
                <button className="icon-btn" title="删除歌单" onClick={() => deletePlaylist(viewedPlaylist)}><Trash2 size={16} /></button>
              </>}
              {(tab === "charts" || tab === "collection") && <button className="qq-btn" disabled={!library.length} onClick={() => setPicker({ tracks: library })}><ListPlus size={16} />收藏到歌单</button>}
            </div>
            {tab === "cache" && <>
              {downloads.tasks}
              <div className="qq-tabs">
                <button className={`qq-tab ${!downloadOnly ? "active" : ""}`} onClick={() => setDownloadOnly(false)}>全部离线文件 · {cachedList.length}</button>
                <button className={`qq-tab ${downloadOnly ? "active" : ""}`} onClick={() => setDownloadOnly(true)}>已下载 · {downloaded.length}</button>
              </div>
            </>}
            {library.length ? renderSongRows(library, selectedLocalPlId) : <div className="empty-placeholder">
              {tab === "playlist" ? "歌单里还没有歌曲，在歌曲右侧选择“添加到歌单”或点亮爱心。" : tab === "cache" ? "点击歌曲右侧的下载按钮，或批量选择后下载。" : "还没有歌曲。"}
              <button className="qq-btn" onClick={() => searchInput.current?.focus()}>搜索歌曲</button>
            </div>}
          </>}

          {(tab === "cloud" || tab === "studio") && !config && (
            <div role="status" className="empty-placeholder">
              {configError ? <>读取设置失败：{configError}<button className="qq-btn" onClick={loadConfig}>重试</button></> : "正在读取设置…"}
            </div>
          )}
          {tab === "cloud" && config && (
            <>
              <div className="view-head">
                <div>
                  <h1>本地与网盘</h1>
                  <p className="view-sub">{cloudView === "folders" ? "打开目录即可选歌。后台只扫描文件信息，播放或下载时才读取音频。" :
                    cloudView === "library" ? "搜索已扫描的歌曲。新文件可在网盘目录中直接播放。" : "设置音乐目录和访问权限，不需要导入音频文件。"}</p>
                </div>
                {cloudView === "settings" && <div className="button-row">
                  <button
                    className="qq-btn"
                    disabled={busy}
                    onClick={async () => {
                      setBusy(true);
                      try {
                        const n = await api.aiScrapeAlist();
                        await refreshIndex();
                        flash(`已更新 ${n} 首网盘歌曲信息`);
                      } catch (e) {
                        flash(String(e), true);
                      } finally {
                        setBusy(false);
                      }
                    }}
                  >
                    <Wand2 size={14} /> AI 刮削网盘文件名
                  </button>
                </div>}
              </div>
              <div className="qq-tabs">
                {(Object.keys(cloudViews) as (keyof typeof cloudViews)[]).map(view =>
                  <button key={view} className={`qq-tab ${cloudView === view ? "active" : ""}`} aria-pressed={cloudView === view}
                    onClick={() => setCloudView(view)}>{cloudViews[view]}</button>
                )}
              </div>
              {cloudView === "library" && <IndexedLibrary render={renderCloud} revision={scanRevision} />}
              {cloudView === "folders" && <CloudBrowser render={renderCloud} changed={refreshIndex} />}
              {cloudView === "settings" && <div className="glass-grid">
                <div className="glass-card">
                  <h2>Alist 网盘直连</h2>
                  <p className="glass-desc">复用已有服务或由 Music1 启动本机的 alist.exe。</p>
                  <div className="form-row">
                    <label htmlFor="alist-mode">启动方式</label>
                    <select id="alist-mode" value={config.alist_mode} onChange={e => {
                      const mode = e.target.value as AppConfig["alist_mode"];
                      setConfig({ ...config, alist_mode: mode,
                        alist_url: config.alist_url || "http://127.0.0.1:5244",
                        alist_dir: config.alist_dir || "D:\\01.tools\\alist" });
                    }}>
                      <option value="external">外部服务（手动管理）</option>
                      <option value="demand">按需启动（浏览或播放时）</option>
                      <option value="startup">随 Music1 启动</option>
                    </select>
                  </div>
                  {config.alist_mode !== "external" && <>
                    <div className="form-row">
                      <label htmlFor="alist-dir">Alist 安装目录</label>
                      <div className="button-row">
                        <input id="alist-dir" value={config.alist_dir} onChange={e => setConfig({ ...config, alist_dir: e.target.value })} />
                        <BrowseFolder flash={flash} select={dir => setConfig({ ...config, alist_dir: dir })} />
                      </div>
                    </div>
                    <p className="glass-desc">只选择可信目录。Alist 沿用原有监听地址，可能允许局域网访问。退出时仅停止 Music1 启动的进程。</p>
                  </>}
                  <div className="form-row">
                    <label htmlFor="alist-url">Alist 地址</label>
                    <input id="alist-url"
                      value={config.alist_url}
                      onChange={e => setConfig({ ...config, alist_url: e.target.value })}
                      placeholder="http://127.0.0.1:5244"
                    />
                  </div>
                  <div className="form-row">
                    <label htmlFor="alist-root">音乐目录路径</label>
                    <input id="alist-root"
                      value={config.alist_root_path}
                      onChange={(e) => setConfig({ ...config, alist_root_path: e.target.value })}
                      placeholder="/夸克网盘/无损音乐"
                    />
                  </div>
                  <div className="form-row">
                    <label htmlFor="alist-token">访问令牌 Token（允许游客访问时可留空）</label>
                    <input id="alist-token"
                      type="password"
                      value={config.alist_token}
                      onChange={(e) => setConfig({ ...config, alist_token: e.target.value })}
                    />
                  </div>
                  <div className="button-row service-actions">
                    <button className="qq-btn primary" disabled={busy} onClick={() => handleAlist("browse")}>保存并浏览</button>
                    <button className="qq-btn" disabled={busy} onClick={() => handleAlist("check")}>
                      {config.alist_mode === "external" ? "保存网盘设置" : "保存并检查状态"}
                    </button>
                    {config.alist_mode !== "external" && <button className="qq-btn" disabled={busy} onClick={() => handleAlist("start")}>保存并启动</button>}
                  </div>
                </div>

                <div className="glass-card">
                  <h2>本地音乐</h2>
                  <p className="glass-desc">支持 FLAC、APE、WAV、ALAC、DSD、MP3、Opus、WMA 等格式，可读取同名 LRC 歌词。</p>
                  <div className="form-row">
                    <label htmlFor="local-dirs">本地目录（每行一个路径）</label>
                    <textarea id="local-dirs"
                      rows={5}
                      value={localDirInput}
                      onChange={(e) => setLocalDirInput(e.target.value)}
                      placeholder={"D:\\Music\nE:\\HiRes"}
                    />
                  </div>
                  <button
                    className="qq-btn"
                    disabled={busy}
                    onClick={async () => {
                      setBusy(true);
                      try {
                        await handleSaveConfig("local");
                        const n = await api.scanLocalDirs();
                        await refreshIndex();
                        setCloudView("library");
                        flash(`已入库 ${n} 首本地音频`);
                      } catch (e) {
                        flash(String(e), true);
                      } finally {
                        setBusy(false);
                      }
                    }}
                  >
                    保存并扫描本地音乐
                  </button>
                  <BrowseFolder flash={flash} select={dir => setLocalDirInput(prev => [...new Set([...prev.split(/\r?\n/).filter(Boolean), dir])].join("\n"))} />
                </div>
              </div>}
            </>
          )}

          {tab === "studio" && config && (
            <>
              <div className="view-head"><h1>设置</h1>
                {isTauri() && <button className="link-btn" onClick={() => api.quit().catch(e => flash(String(e), true))}>退出 Music1</button>}
              </div>
              <div className="qq-tabs">
                {(Object.keys(sections) as (keyof typeof sections)[]).map(s => (
                  <button key={s} className={`qq-tab ${settings === s ? "active" : ""}`} aria-pressed={settings === s} onClick={() => setSettings(s)}>{sections[s]}</button>
                ))}
              </div>
               {settings === "general" && <GeneralSettings blocked={blocked} unblock={toggleBlocked} flash={flash} />}
              {settings === "playback" && <div className="local-settings">
                <h2>首选音质</h2>
                <div className="sound-options" role="group" aria-label="首选音质">
                  {(Object.keys(qualities) as Quality[]).map(id => <button key={id} disabled={player.loading}
                    aria-pressed={config.preferred_quality === id} onClick={() => changeQuality(id)}>{qualities[id]}</button>)}
                </div>
                <p className="view-sub">在线歌曲按音源权限逐级降档。本地和网盘保留原文件音质。</p>
                {configToggle("online_first", "优先尝试在线音源", "关闭时优先播放已有下载和缓存。开启后先尝试在线版本，不可用时再读取本机文件。")}
                <h2>播放方式</h2>
                <Option name="autoNext" label="自动播放下一首" description="关闭后播完当前歌曲就停止，单曲循环也会暂停。" />
                <Option name="gapless" label="无缝播放" description="自动连播时提前准备下一首。格式兼容且缓冲就绪时连续输出，不插入静音。" />
                {player.direct ? <p className="view-sub">直通时停用音效、音量平衡和渐入渐出。</p> :
                  <Option name="fade" label="音乐渐入渐出" initial={0} description="歌曲开头和结尾各平滑调整约 1 秒。启用时不使用无缝播放。" />}
                 <Option name="memoryPlayback" label="本地文件使用内存播放" initial={0} description="从下一首起，将不超过 128 MB 的本地或离线音频载入内存。大文件仍从磁盘读取。" />
                <Option name="singleInsert" label="点播时只加入这一首" initial={0} description="保留队列，已有歌曲直接跳转。搜索结果、播放全部和批量播放仍替换队列。" />
                {isTauri() && <OutputSettings flash={flash} player={player} pending={!!pending} preset={presets[preset] ?? preset} />}
              </div>}
              {settings === "shortcuts" && <ShortcutSettings flash={flash} />}
              {settings === "download" && <div className="local-settings">
                {configToggle("prefer_mp3", "优先下载 MP3", "新下载时优先尝试支持 MP3 的音质档位。已有缓存直接复用，不转码。")}
                <DownloadSettings flash={flash} />
              </div>}
               {settings === "network" && <NetworkSettings flash={flash} />}
              {settings === "lyrics" && <DesktopLyricsSettings onError={message => flash(message, true)} />}
              {settings === "storage" && <StorageSettings config={config} entries={cachedList} refresh={setCachedList} flash={flash}
                saved={(cache_dir, max_cache_gb) => setConfig(prev => prev && { ...prev, cache_dir, max_cache_gb })} />}
              {settings === "account" && (
                <div className="glass-card">
                  <h2>QQ 音乐</h2>
                  <p className="glass-desc">在官网登录后，保持登录窗口打开，回到这里保存授权。普通 QQ 登录不能代替音乐授权。</p>
                  <div className="button-row">
                    <button className="qq-btn primary" disabled={busy} onClick={() => api.openQQLogin().catch(e => flash(String(e), true))}>打开 QQ 音乐官网</button>
                    <button className="qq-btn" disabled={busy} onClick={() => updateLogin(api.saveQQLogin, "已保存 QQ 音乐授权")}>保存 QQ 音乐授权</button>
                  </div>
                  <p className="glass-desc">搜索无需会员。登录有效不代表每首歌都能完整播放，具体音质和权限以平台返回为准。</p>
                  <h2>Apple Music</h2>
                  <p className="glass-desc">在苹果官网登录并播放，网页与本机队列独立。无需粘贴 Cookie。若无法登录或播放，请使用系统浏览器。</p>
                  <div className="button-row">
                    <button className="qq-btn" onClick={() => openWeb(null)}>打开 Apple Music 网页版</button>
                    <button className="link-btn" onClick={() => openWeb(null, true)}>在系统浏览器打开</button>
                    {loggedSources.includes("apple") && <button className="link-btn" disabled={busy}
                      onClick={() => updateLogin(() => api.logoutSource("apple"), "已移除旧版 Apple 凭据")}>移除旧版 Apple 凭据</button>}
                  </div>
                  <h2>平台凭据</h2>
                  <div className="glass-desc" role="status">
                    {!loggedSources.length && "尚未保存平台凭据"}
                    {loggedSources.map(source => <div key={source}>
                      {SOURCE_LABELS[source] || source}：{["qq", "netease", "bilibili"].includes(source)
                        ? loginStatus[source] ?? "正在验证登录…" : "凭据已保存"}
                    </div>)}
                  </div>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 8, marginBottom: 14 }}>
                    {(["netease", "bilibili"] as const).map((src) => (
                      <button
                        key={src}
                        className={`qq-btn ${loggedSources.includes(src) ? "" : "primary"}`}
                        onClick={() => handleStartQr(src)}
                      >
                        {loggedSources.includes(src) ? (
                          <CheckCircle2 size={14} color="var(--jade)" />
                        ) : (
                          <QrCode size={14} />
                        )}
                        {SOURCE_LABELS[src]}扫码
                      </button>
                    ))}
                  </div>

                  {qrSession && qrDataUrl && (
                    <div
                      style={{
                        display: "flex",
                        flexDirection: "column",
                        alignItems: "center",
                        gap: 8,
                        padding: 14,
                        borderRadius: 12,
                        background: "rgba(0,0,0,0.4)",
                        marginBottom: 12,
                      }}
                    >
                      <img
                        src={qrDataUrl}
                        alt="QR"
                        style={{ width: 156, height: 156, borderRadius: 8, background: "#fff", padding: 6 }}
                      />
                      <span style={{ fontSize: 12.5, color: "var(--text-sub)" }}>{qrHint}</span>
                    </div>
                  )}

                  <div className="form-row">
                    <label htmlFor="platform-token">{credentialHints[cookieSource] || "手动粘贴所选平台的 Cookie"}</label>
                    <div style={{ display: "flex", gap: 8 }}>
                      <select
                        aria-label="凭据所属平台"
                        value={cookieSource}
                        onChange={(e) => { setCookieSource(e.target.value); setCookieText(""); }}
                        style={{ width: 148 }}
                      >
                        <option value="qishui">汽水音乐</option>
                        <option value="netease">网易云</option>
                        <option value="qq">QQ音乐</option>
                        <option value="bilibili">B站音频</option>
                        <option value="kuwo">酷我</option>
                        {Object.keys(credentialHints).map(id => <option key={id} value={id}>{SOURCE_LABELS[id]}</option>)}
                      </select>
                      <input
                        style={{ flex: 1 }}
                        type="password"
                        autoComplete="off"
                        value={cookieText}
                        onChange={(e) => setCookieText(e.target.value)}
                        id="platform-token"
                        placeholder={credentialHints[cookieSource] ? "粘贴凭据" : "粘贴 Cookie"}
                      />
                    </div>
                  </div>
                  <div style={{ display: "flex", gap: 8 }}>
                    <button
                      className="qq-btn"
                      disabled={busy || !cookieText.trim()}
                      onClick={() => updateLogin(async () => {
                        await api.saveManualCookie(cookieSource, cookieText);
                        setCookieText("");
                      }, "已保存登录凭据")}
                    >
                      保存凭据
                    </button>
                    {loggedSources.includes(cookieSource) && (
                      <button
                        className="qq-btn"
                        disabled={busy}
                        onClick={() => updateLogin(() => api.logoutSource(cookieSource), "已移除本机授权")}
                      >
                        移除本机授权
                      </button>
                    )}
                  </div>
                </div>
              )}
              {settings === "dj" && (
                <div className="glass-card">
                  <h2>AI 电台</h2>
                  <p className="glass-desc">兼容 OpenAI / Gemini / DeepSeek 或本机免 Key 的 Ollama。</p>
                  <div style={{ display: "grid", gridTemplateColumns: "1.4fr 1fr", gap: 8 }}>
                    <div className="form-row">
                      <label>API 地址</label>
                      <input
                        value={config.llm_base_url}
                        onChange={(e) => setConfig({ ...config, llm_base_url: e.target.value })}
                      />
                    </div>
                    <div className="form-row">
                      <label>模型</label>
                      <input
                        value={config.llm_model}
                        onChange={(e) => setConfig({ ...config, llm_model: e.target.value })}
                      />
                    </div>
                  </div>
                  <div className="form-row">
                    <label>API Key</label>
                    <input
                      type="password"
                      value={config.llm_api_key}
                      onChange={(e) => setConfig({ ...config, llm_api_key: e.target.value })}
                      placeholder="sk-..."
                    />
                  </div>
                  <div className="form-row">
                    <label>此刻想听什么氛围？</label>
                    <textarea
                      rows={3}
                      value={djPrompt}
                      onChange={(e) => setDjPrompt(e.target.value)}
                    />
                  </div>
                  <div style={{ display: "flex", gap: 8 }}>
                    <button className="qq-btn" onClick={() => handleSaveConfig("dj").catch(e => flash(String(e), true))}>
                      保存配置
                    </button>
                    <button
                      className="qq-btn primary"
                      disabled={busy || !djPrompt.trim()}
                      onClick={async () => {
                        setBusy(true);
                        try {
                          await handleSaveConfig("dj");
                          const pl = await api.aiCurateDj(djPrompt);
                          navigate({ tab: "playlist", id: pl.id });
                          flash(`已保存歌单《${pl.name}》，共 ${pl.tracks.length} 首`);
                          void refreshFavSet().catch(e => flash(`歌单已保存，刷新列表失败：${e}`, true));
                          await play(pl.tracks[0], { queue: pl.tracks, queueIndex: 0 });
                        } catch (e) {
                          flash(String(e), true);
                        } finally {
                          setBusy(false);
                        }
                      }}
                    >
                      {busy ? <Loader2 size={14} className="spin" /> : <Sparkles size={14} />} 生成歌单并开播
                    </button>
                  </div>
                </div>
              )}
              {settings === "plugins" && <SourcePreferences config={config} logged={loggedSources} busy={busy}
                authorize={id => { setCookieText(""); setCookieSource(id); setSettings("account"); stage.current?.scrollTo(0, 0); }}
                save={async source_settings => {
                  setBusy(true);
                  try {
                    await api.saveConfig("sources", { ...config, source_settings });
                    setConfig(prev => prev && { ...prev, source_settings });
                  } catch (err) { flash(`音源偏好未保存：${err}`, true); }
                  finally { setBusy(false); }
                }} />}
              {settings === "plugins" && <div id="scripts" className="glass-card">
                <div className="plugin-tools">
                  <div>
                    <h2>音源脚本（已加载 {plugins.length} 个）</h2>
                    <p className="glass-desc">自改脚本不能直接读取登录凭据。仅向对应平台的官方 HTTPS 接口自动附带 Cookie。</p>
                  </div>
                  <div style={{ display: "flex", gap: 8 }}>
                    <select
                       aria-label="音源脚本"
                       value={editingPlugin}
                       onChange={(e) => setEditingPlugin(e.target.value)}
                    >
                      {Object.keys(ONLINE_LABELS).map((id) => (
                        <option key={id} value={id}>
                          {id}.js ({SOURCE_LABELS[id]})
                        </option>
                      ))}
                    </select>
                    <button
                      className="qq-btn primary"
                      onClick={async () => {
                        await api.savePlugin(editingPlugin, pluginCode);
                        flash(`${editingPlugin}.js 已热更新生效`);
                      }}
                    >
                      保存热更新
                    </button>
                    <button
                      className="qq-btn"
                      onClick={async () => {
                        const msg = window.prompt("输入报错现象交由 AI 诊断脚本：", "无法取流");
                        if (!msg) return;
                        setBusy(true);
                        try {
                          setDiagReport(await api.aiDiagnosePlugin(editingPlugin, msg));
                        } catch (e) {
                          flash(String(e), true);
                        } finally {
                          setBusy(false);
                        }
                      }}
                    >
                      AI 脚本诊断
                    </button>
                    <button
                      className="qq-btn"
                      onClick={async () => {
                        if (!window.confirm("恢复默认将覆盖已修改的内置音源脚本，确定继续？")) return;
                        await api.resetPlugins();
                        setPluginCode(await api.readPlugin(editingPlugin));
                        flash("已恢复内置默认音源脚本");
                      }}
                    >
                      恢复默认
                    </button>
                  </div>
                </div>
                <div className="form-row">
                  <textarea
                    className="code-area"
                    value={pluginCode}
                    onChange={(e) => setPluginCode(e.target.value)}
                    spellCheck={false}
                  />
                </div>
                {diagReport && (
                  <pre
                    style={{
                      background: "rgba(0,0,0,0.45)",
                      padding: 14,
                      borderRadius: 10,
                      whiteSpace: "pre-wrap",
                      fontSize: 12,
                      color: "var(--text-sub)",
                    }}
                  >
                    {diagReport}
                  </pre>
                )}
              </div>}
            </>
          )}
        </div>
        {showLyrics && <LyricsStage key={currentKey} player={player} lyrics={lyrics} loop={loop} onClose={() => setShowLyrics(false)} />}
        {showQueue && <>
          <div className="dismiss-layer" onClick={() => setShowQueue(false)} />
          <aside className="queue-drawer">
            <div className="menu-heading">
              <strong>播放队列 · {player.queue.length} 首</strong>
              <button className="link-btn" disabled={!player.queue.length} onClick={() => setPicker({ tracks: player.queue })}>存为歌单</button>
              <button className="link-btn" disabled={!player.queue.length} onClick={() => control("stop")}>停止并清空</button>
              <button className="icon-btn" title="关闭队列" onClick={() => setShowQueue(false)}><X size={16} /></button>
            </div>
            <div className="queue-scroll">
              {!player.queue.length && <div className="empty-placeholder">队列为空，双击歌曲开始播放</div>}
              {player.queue.map((t, i) => (
                 <div key={`${keyOf(t)}:${i}`} className={`queue-item ${i === player.queue_index ? "playing" : ""}`} onContextMenu={e => songMenu(e, player.queue, i, "queue")}>
                  <button className="mini-song-card" onClick={() => play(t, { queueIndex: i })}>
                    <Cover src={t.cover_url} className="row-cover" />
                    <div className="mini-info"><div className="mini-title">{t.title}</div><div className="mini-artist">{t.artist}</div></div>
                  </button>
                  <button className="icon-btn" title="上移" disabled={!i || player.loading} onClick={() => api.moveQueued(i, i - 1).then(setPlayer).catch(e => flash(String(e), true))}><ChevronUp size={16} /></button>
                  <button className="icon-btn" title="下移" disabled={i === player.queue.length - 1 || player.loading} onClick={() => api.moveQueued(i, i + 1).then(setPlayer).catch(e => flash(String(e), true))}><ChevronDown size={16} /></button>
                  {i === player.queue_index ? <Music2 size={15} /> : <button title="移出队列" className="icon-btn" disabled={player.loading} onClick={() => control("remove", i)}><X size={14} /></button>}
                </div>
              ))}
            </div>
          </aside>
        </>}
        {inspection && <SourceInspector tracks={inspection} close={() => setInspection(null)} openWeb={openWeb} />}
      </main>
      <PlayerBar player={playhead} pending={pending} quality={config?.preferred_quality} liked={favKeys.has(currentKey)}
        preset={preset} setPreset={setPreset} loop={loop}
         songMenu={e => current && !pending && songMenu(e, [current], 0, "dock")}
        setTimer={seconds => api.setSleepTimer(seconds).then(setPlayer).catch(e => flash(String(e), true))}
        lyricsOpen={showLyrics} queueOpen={showQueue} control={control} changeQuality={changeQuality}
        switchSource={preferred => current && play(current, { preferred })} toggleLike={() => current && toggleFav(current)}
        toggleLyrics={() => { setShowQueue(false); setShowLyrics(v => !v); }} toggleQueue={() => setShowQueue(v => !v)}
        onError={message => flash(message, true)} />
      {toast && !picker && <div className={`floating-toast ${toast.isError ? "error" : ""}`} role="status">{toast.text}</div>}
      {failure && <div className="playback-error" role="alert">
        <span>{failure.message}</span>
        {failure.retry && <button className="qq-btn" onClick={failure.retry}>重试</button>}
        <button className="icon-btn" title="关闭提示" onClick={() => setFailure(null)}><X size={15} /></button>
      </div>}
      <dialog className="playlist-picker" ref={dialog} onClose={() => setPicker(null)}>
        <div className="menu-heading"><strong>{picker?.rename ? "重命名歌单" : picker?.tracks ? `添加 ${picker.tracks.length} 首到歌单` : "新建歌单"}</strong><button className="icon-btn" title="关闭" onClick={() => dialog.current?.close()}><X size={16} /></button></div>
        {picker?.tracks && <div className="picker-list">{localPlaylists.map(pl =>
          <button key={pl.id} className="menu-item" onClick={() => changePlaylist(pl.id, picker.tracks!)}><span className="truncate">{pl.name}</span><Plus size={16} /></button>
        )}</div>}
        <form className="form-row" onSubmit={async e => {
          e.preventDefault();
          const name = playlistName.trim();
          if (!name || busy) return;
          setBusy(true);
          try {
            if (picker?.rename) {
              await api.renamePlaylist(picker.rename.id, name);
               setLocalView(prev => prev?.id === picker.rename!.id ? { ...prev, name } : prev);
              flash("歌单已重命名");
            } else {
              const id = await api.createLocalPlaylist(name, picker?.tracks);
              if (picker?.tracks) flash(`已添加到《${name}》`);
              else navigate({ tab: "playlist", id });
            }
            await refreshFavSet();
            dialog.current?.close();
          } catch (err) { flash(String(err), true); }
          finally { setBusy(false); }
        }}>
          <input aria-label="新歌单名称" placeholder="新歌单名称" value={playlistName} maxLength={80} onChange={e => setPlaylistName(e.target.value)} />
          <button className="qq-btn primary" disabled={busy || !playlistName.trim()}>{picker?.rename ? "保存" : picker?.tracks ? "新建并添加" : "新建"}</button>
        </form>
        {toast?.isError && <p role="alert">{toast.text}</p>}
      </dialog>
    </div>
  );
}
