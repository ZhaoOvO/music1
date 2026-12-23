import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { CheckCheck, Download, ExternalLink, Heart, ListChecks, ListPlus, Loader2, Music2, Play, SkipForward, Trash2, X } from "lucide-react";
import { Cover, fmtTime } from "./PlayerBar";
import { keyOf, visibleTracks, type GroupBy, type Order } from "./library";
import { catalogOnly, SOURCE_LABELS, supportsDownload, webOnly, type CachedEntry, type PlayerStatus, type Track } from "./types";

interface Props {
  tracks: Track[];
  alternatives: Record<string, Track[]>;
  cache: Map<string, CachedEntry>;
  offline: boolean;
  libraryFilter?: { query: string; change: (text: string) => void; pending: boolean };
  cloudList?: React.MutableRefObject<Track[]>;
  loadPage?: () => void;
  player: PlayerStatus;
  pending: Track | null;
  likes: Set<string>;
  play: (queue: Track[], index?: number, preferred?: Track) => void;
  like: (track: Track) => void;
  next: (track: Track) => void;
  pick: (tracks: Track[]) => void;
  remove?: (tracks: Track[]) => void;
  download: (tracks: Track[]) => void;
  erase: (track: Track) => void;
  browse: (by: GroupBy, track: Track, from: Track[]) => void;
  songMenu: (event: React.MouseEvent, tracks: Track[], index: number) => void;
}

export function LoadMore({ next }: { next: () => void }) {
  const button = useRef<HTMLButtonElement>(null);
  const callback = useRef(next);
  useLayoutEffect(() => { callback.current = next; }, [next]);
  useEffect(() => {
    const node = button.current;
    if (!node || typeof IntersectionObserver === "undefined") return;
    const observer = new IntersectionObserver(([entry]) => {
      if (entry.isIntersecting && button.current === node) callback.current();
    });
    observer.observe(node);
    return () => observer.disconnect();
  }, []);
  return <div className="list-next"><button ref={button} className="qq-btn" onClick={next}>加载下一页</button></div>;
}

const PAGE = 40;

export function TrackList({ tracks, alternatives, cache, offline, libraryFilter, cloudList, loadPage, player, pending, likes, play, like, next, pick, remove, download, erase, browse, songMenu }: Props) {
  const partial = !!loadPage || !!libraryFilter?.pending;
  const [limit, setLimit] = useState(PAGE);
  const [query, setQuery] = useState("");
  const [order, setOrder] = useState<Order>("default");
  const [selection, setSelection] = useState<Set<string> | null>(null);
  const list = useMemo(() => visibleTracks(tracks, query, order), [tracks, query, order]);
  const rows = useMemo(() => list.length > limit ? list.slice(0, limit) : list, [list, limit]);
  const selected = useMemo(() => selection ? list.filter(t => selection.has(keyOf(t))) : [], [selection, list]);
  useLayoutEffect(() => {
    if (!cloudList) return;
    cloudList.current = list;
    return () => { cloudList.current = []; };
  }, [cloudList, list]);
  const current = player.current_track && keyOf(player.current_track);
  const waiting = pending && keyOf(pending);
  const all = !!list.length && selected.length === list.length;
  const canDownload = (t: Track) => supportsDownload(t.source) && !cache.get(keyOf(t))?.downloaded;
  const playable = (t: Track) => !webOnly(t);
  const filter = libraryFilter ?? { query, change: setQuery };
  return <div className="track-list">
    <div className="list-tools button-row">
      {selection ? <>
        <label><input type="checkbox" checked={all} onChange={() => setSelection(new Set(all ? [] : list.map(keyOf)))} />{partial ? "全选已加载" : "全选"} · {selected.length}</label>
        <button className="qq-btn primary" disabled={!selected.some(playable)} onClick={() => play(selected)}><Play size={14} />播放</button>
        <button className="qq-btn" disabled={!selected.length} onClick={() => pick(selected)}><ListPlus size={16} />添加到歌单</button>
        <button className="qq-btn" disabled={!selected.some(canDownload)} onClick={() => download(selected.filter(canDownload))}><Download size={14} />下载</button>
        {remove && <button className="qq-btn" disabled={!selected.length} onClick={() => {
          if (window.confirm(`从歌单中移除选中的 ${selected.length} 首歌曲？原始文件不会被删除。`)) remove(selected);
        }}><Trash2 size={14} />移除</button>}
        <button className="link-btn" onClick={() => setSelection(null)}><X size={15} />退出批量</button>
      </> : <>
        <button className="qq-btn primary" disabled={!list.some(playable)} onClick={() => play(list)}><Play size={14} fill="currentColor" />{partial ? "播放已加载" : "播放全部"}</button>
        <button className="qq-btn" disabled={!list.length} onClick={() => setSelection(new Set())}><ListChecks size={16} />批量操作</button>
        <select aria-label="歌曲排序" value={order} onChange={e => { setOrder(e.target.value as Order); setLimit(PAGE); }}>
          <option value="default">默认顺序</option><option value="title">按歌名</option><option value="artist">按歌手</option><option value="duration_sec">按时长</option>
        </select>
        <input type="search" aria-label={libraryFilter ? "搜索本地与网盘" : "筛选当前列表"} placeholder={libraryFilter ? "搜索已索引歌曲" : partial ? "筛选已加载歌曲" : "筛选歌名、歌手、专辑"} value={filter.query} onChange={e => { setLimit(PAGE); filter.change(e.target.value); }} />
      </>}
    </div>
    {!list.length ? !libraryFilter?.pending && <div className="empty-placeholder">{filter.query ? <>列表中没有匹配的歌曲<button className="qq-btn" onClick={() => filter.change("")}>清除筛选</button></> : "在「导入设置」扫描本地音乐，或打开网盘目录添加歌曲。"}</div> : <>
      <div className="song-list-head">
        <span>{selection ? "选择" : "#"}</span><span>歌曲 / 歌手</span><span className="album-cell">专辑</span>
        <span>{offline ? "离线文件" : "音源"}</span><span>时长</span><span className="row-end">操作</span>
      </div>
      {rows.map((t, i) => {
        const key = keyOf(t);
        const liked = likes.has(key);
        const cached = cache.get(key);
        const external = webOnly(t);
        const toggle = () => {
          const updated = new Set(selection);
          if (updated.has(key)) updated.delete(key); else updated.add(key);
          setSelection(updated);
        };
        return <div key={`${key}:${i}`} className={`song-row ${current === key ? "playing" : ""} ${selection?.has(key) ? "selected" : ""}`}
           onContextMenu={e => songMenu(e, list, i)}
          onClick={e => { if (selection && !(e.target as HTMLElement).closest("button,input")) toggle(); }}
          onDoubleClick={e => { if (!selection && !(e.target as HTMLElement).closest("button")) play(list, i); }}>
          {selection ? <input type="checkbox" aria-label={`选择 ${t.title}`} checked={selection.has(key)} onChange={toggle} /> :
            <span className="track-index tabular">{waiting === key ? <Loader2 size={16} className="spin" /> : current === key && player.playing ? <Music2 size={16} /> : String(i + 1).padStart(2, "0")}</span>}
          <div className="song-cell-main">
            <Cover src={current === key ? player.current_track?.cover_url : t.cover_url} className="row-cover" />
            <div className="mini-info">
              <div className="mini-title" title={t.title}>{t.title}</div>
              {t.artist ? <button className="mini-artist" title={`查看歌手：${t.artist}`} onClick={() => browse("artist", t, tracks)}>{t.artist}</button> : <div className="mini-artist">未知歌手</div>}
            </div>
          </div>
          {t.album ? <button className="mini-artist album-cell" title={`查看专辑：${t.album}`} onClick={() => browse("album", t, tracks)}>{t.album}</button> : <span className="mini-artist album-cell">—</span>}
          <div className="source-pills">
            {offline && cached ? <span>{cached.downloaded ? "已下载" : cached.pinned ? "收藏缓存" : "自动缓存"} · {cached.ext.toUpperCase()} · {(cached.size_bytes / 1048576).toFixed(1)} MB</span> :
              [t, ...(alternatives[key] || [])].map(cand => {
                const label = SOURCE_LABELS[cand.source] || cand.source;
                const discovery = catalogOnly(cand.source);
                return <button key={keyOf(cand)} className={`src-chip ${current === key && player.active_source === cand.source ? "active-src" : ""}`}
                  title={external ? `在${label}官网收听` : discovery ? `${label} 提供曲目信息，点击自动匹配完整音源` : `优先使用${label}播放${cand.is_vip ? "，可能需要会员" : ""}`}
                  onClick={e => { if (e.detail < 2) play(list, i, discovery ? undefined : cand); }}>
                  {cand.source === "apple" ? "Apple" : label}{external ? " · 官网" : discovery && " · 匹配"}
                </button>;
              })}
          </div>
          <span className="duration tabular">{t.duration_sec ? fmtTime(t.duration_sec) : "—"}</span>
          <div className="row-actions">
            <button className="icon-btn" title={external ? "在官网收听" : "播放"} onClick={e => { if (e.detail < 2) play(list, i); }}>{external ? <ExternalLink size={15} /> : <Play size={15} />}</button>
            <button className={`heart-btn ${liked ? "liked" : ""}`} title={liked ? "取消喜欢" : "喜欢"} onClick={() => like(t)}><Heart size={15} fill={liked ? "currentColor" : "none"} /></button>
            {!external && <button className="icon-btn" title="下一首播放" disabled={player.loading} onClick={() => next(t)}><SkipForward size={15} /></button>}
            <button className="icon-btn" title="添加到歌单" onClick={() => pick([t])}><ListPlus size={17} /></button>
            {supportsDownload(t.source) && (cached?.downloaded ? <CheckCheck aria-label="已下载" size={15} /> : <button className="icon-btn" title={catalogOnly(t.source) ? "匹配其他音源并下载" : "下载到本机"} onClick={() => download([t])}><Download size={15} /></button>)}
            {offline ? <button className="icon-btn" title="删除离线文件" onClick={() => erase(t)}><Trash2 size={14} /></button> : remove && <button className="icon-btn" title="从歌单移除" onClick={() => remove([t])}><Trash2 size={14} /></button>}
          </div>
        </div>;
      })}
    </>}
    {limit < list.length ? <LoadMore key={limit} next={() => setLimit(limit + PAGE)} /> :
      loadPage && <LoadMore key="remote" next={loadPage} />}
  </div>;
}
