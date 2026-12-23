import { useEffect, useState } from "react";
import {
  Check, ChevronDown, Heart, ListMusic, Loader2, Music2, Pause, Play, Repeat, Repeat1,
  Shuffle, SkipBack, SkipForward, SlidersHorizontal, Timer, Volume2, VolumeX, X,
} from "lucide-react";
import { DesktopLyricsButton } from "./Lyrics";
import { outputLabel } from "./OutputSettings";
import { api } from "./api";
import { SOURCE_LABELS, standalone, type PlayerStatus, type Quality, type Track } from "./types";

export const qualities: Record<Quality, string> = {
  standard: "标准", high: "高品质", lossless: "无损", hires: "Hi-Res",
};
const modes = { list: "列表循环", single: "单曲循环", shuffle: "随机播放" };
export const presets: Record<string, string> = {
  original: "原声", bass: "重低音", vocal: "人声", treble: "明亮", pop: "流行",
  rock: "摇滚", classical: "古典", jazz: "爵士", electronic: "电子",
};
const menus = { quality: "首选音质", source: "切换音源", sound: "音效", timer: "定时暂停" };

export function fmtTime(sec: number) {
  const time = Number.isFinite(sec) ? Math.max(0, Math.floor(sec)) : 0;
  return `${String(Math.floor(time / 60)).padStart(2, "0")}:${String(time % 60).padStart(2, "0")}`;
}

export function Cover({ src, className, size = 18 }: { src?: string | null; className: string; size?: number }) {
  const [failed, setFailed] = useState<string>();
  return src && src !== failed ? (
    <img className={className} src={src} alt="" referrerPolicy="no-referrer" loading="lazy" onError={() => setFailed(src)} />
  ) : <span className={className}><Music2 size={size} strokeWidth={1.6} /></span>;
}

interface Props {
  player: PlayerStatus;
  pending: Track | null;
  quality?: Quality;
  liked: boolean;
  lyricsOpen: boolean;
  queueOpen: boolean;
  setTimer: (seconds: number | null) => void;
  preset: string;
  setPreset: (value: string) => void;
  loop: (range: [number, number] | null) => void;
  control: (action: string, value?: number) => void;
  changeQuality: (quality: Quality) => void;
  switchSource: (source: Track) => void;
   songMenu: React.MouseEventHandler;
  toggleLike: () => void;
  toggleLyrics: () => void;
  toggleQueue: () => void;
  onError: (message: string) => void;
}

export function Progress({ player, control }: { player: Pick<PlayerStatus, "position_sec" | "duration_sec" | "loop_range">; control: Props["control"] }) {
  const [drag, setDrag] = useState<number | null>(null);
  const time = drag ?? player.position_sec;
  const max = player.duration_sec || 1;
  const target = (event: React.PointerEvent<HTMLInputElement>) => {
    const { left, width } = event.currentTarget.getBoundingClientRect();
    return Math.max(0, Math.min(1, (event.clientX - left) / width)) * max;
  };
  return <div className="dock-progress-row tabular">
    <span>{fmtTime(time)}</span>
    <div className="seek-track">
      {player.loop_range && <span aria-hidden style={{left: `${player.loop_range[0] / max * 100}%`, right: `${100 - player.loop_range[1] / max * 100}%`}} />}
    <input className="qq-range" type="range" aria-label="播放进度" min={0} max={max} step={0.1} disabled={!player.duration_sec}
      value={Math.min(time, max)} style={{ "--filled": `${100 * Math.min(time / max, 1)}%` } as React.CSSProperties}
      aria-valuetext={`${fmtTime(time)} / ${fmtTime(player.duration_sec)}`}
      onPointerDown={e => {
        if (!e.isPrimary || e.button !== 0) return;
        e.preventDefault();
        e.currentTarget.focus();
        e.currentTarget.setPointerCapture(e.pointerId);
        setDrag(target(e));
      }}
      onPointerMove={e => { if (e.currentTarget.hasPointerCapture(e.pointerId)) setDrag(target(e)); }}
      onPointerUp={e => {
        if (e.currentTarget.hasPointerCapture(e.pointerId)) control("seek", target(e));
        setDrag(null);
      }}
      onLostPointerCapture={() => setDrag(null)}
      onChange={e => { if (drag === null) control("seek", Number(e.target.value)); }} />
    </div>
    <span>{fmtTime(player.duration_sec)}</span>
  </div>;
}

function RepeatRange({ player, loop, onError }: Pick<Props, "player" | "loop" | "onError">) {
  const [start, setStart] = useState<number>();
  const range = player.loop_range;
  const [busy, setBusy] = useState(false);
  const label = range ? `取消 A-B 循环（${fmtTime(range[0])} – ${fmtTime(range[1])}）`
    : start !== undefined ? `设置 B 点并循环（A 点 ${fmtTime(start)}，右键取消）` : "A-B 循环：设置起点";
  async function mark() {
    if (range) { loop(null); return; }
    setBusy(true);
    try {
      const [seconds] = await api.playerProgress();
      if (start === undefined) {
        if (seconds > player.duration_sec - 0.25) return onError("请先将进度移到片段开头");
        setStart(seconds);
      } else if (seconds < start + 0.25) onError("请在 A 点之后至少 0.25 秒处设置 B 点");
      else { loop([start, seconds]); setStart(undefined); }
    } catch (e) { onError(String(e)); }
    finally { setBusy(false); }
  }
  return <button className={`icon-btn loop-button ${range || start !== undefined ? "active" : ""}`}
    title={label} aria-label={label} aria-pressed={!!range} disabled={busy || !player.active_source || !player.duration_sec || player.loading}
    onClick={mark} onKeyDown={e => { if (e.key === "Escape") setStart(undefined); }}
    onContextMenu={e => { e.preventDefault(); setStart(undefined); if (range) loop(null); }}>
    {start !== undefined && !range ? "B" : "A-B"}
  </button>;
}

export function PlayerBar({ player, pending, quality, liked, lyricsOpen, queueOpen, setTimer, control, changeQuality, switchSource, toggleLike, toggleLyrics, toggleQueue, songMenu, onError, preset, setPreset, loop }: Props) {
  const [panel, setPanel] = useState<keyof typeof menus | null>(null);
  const remaining = player.sleep_remaining_sec;
  const sleepLabel = remaining === null ? "定时暂停" : remaining ? `${fmtTime(remaining)} 后暂停` : "播完本首暂停";
  const [candidates, setCandidates] = useState<Track[] | null>(null);
  const direct = player.direct;
  const current = player.current_track;
  const track = pending ?? current;
  const key = current && `${current.source}:${current.id}`;
  const loading = !!pending || player.loading;
  const source = player.active_source && (SOURCE_LABELS[player.active_source] || player.active_source);
  const mode = player.play_mode;
  const ModeIcon = mode === "list" ? Repeat : mode === "single" ? Repeat1 : Shuffle;
  const specs = [player.format?.toUpperCase(), player.bitrate_kbps && `${player.bitrate_kbps} kbps`,
    player.sample_rate_hz && `${player.sample_rate_hz / 1000} kHz`, player.bit_depth && `${player.bit_depth} bit`].filter(Boolean).join(" · ");

  useEffect(() => { setPanel(null); }, [key, direct]);
  useEffect(() => {
    if (!panel) return;
    const close = (e: KeyboardEvent) => { if (e.key === "Escape") setPanel(null); };
    window.addEventListener("keydown", close);
    return () => window.removeEventListener("keydown", close);
  }, [panel]);
  useEffect(() => {
    if (panel !== "source" || !current) return;
    let stale = false;
    setCandidates(null);
    api.sourceOptions(current).then(items => { if (!stale) setCandidates(items); }).catch(err => {
      if (!stale) { setPanel(null); onError(String(err)); }
    });
    return () => { stale = true; };
  }, [panel, key]);

  return (
    <footer className="qq-dock">
       <div className="dock-left" onContextMenu={songMenu}>
        <button className="cover-btn" title="打开歌词" disabled={!current} onClick={toggleLyrics}>
          <Cover src={track?.cover_url} className="dock-cover" size={22} />
        </button>
        <div className="dock-meta">
          <div className="dock-song-line">
            <strong className="truncate" title={track?.title}>{track?.title || "还没有播放歌曲"}</strong>
            {current && !pending && <button title={liked ? "取消喜欢" : "喜欢"} className={`heart-btn ${liked ? "liked" : ""}`} onClick={toggleLike}>
              <Heart size={15} fill={liked ? "currentColor" : "none"} />
            </button>}
          </div>
          <div className="dock-info">
            {loading ? <span className="truncate">正在获取音频…</span> : current ? <>
              <span className="truncate">{current.artist || "未知歌手"}</span>
              <button className="source-control" title="查看或切换播放音源" aria-expanded={panel === "source"} onClick={() => setPanel("source")}>
                {player.cached_offline && source !== "本地" && source !== "离线缓存" ? "缓存 · " : ""}{source || "待续播"}<ChevronDown size={12} />
              </button>
            </> : "搜索歌曲，或从曲库开始播放"}
          </div>
        </div>
      </div>
      <div className="dock-center">
        <div className="dock-controls">
          <button className="icon-btn" title={`${modes[mode]}，点击切换`} onClick={() => control("mode")}><ModeIcon size={17} /></button>
          <button className="icon-btn" disabled={!player.queue.length} title="上一首 (Ctrl+←)" onClick={() => control("prev")}><SkipBack size={19} fill="currentColor" /></button>
          <button className="dock-play-btn" disabled={!current && loading} title={player.playing ? "暂停 (空格)" : "播放 (空格)"} onClick={() => control("toggle")}>
            {loading && !current ? <Loader2 size={19} className="spin" /> : player.playing ? <Pause size={20} fill="currentColor" /> : <Play size={20} fill="currentColor" />}
          </button>
          <button className="icon-btn" disabled={!player.queue.length} title="下一首 (Ctrl+→)" onClick={() => control("next")}><SkipForward size={19} fill="currentColor" /></button>
          <button className={`icon-btn ${queueOpen ? "active" : ""}`} title={`播放队列 (${player.queue.length})`} aria-expanded={queueOpen} onClick={toggleQueue}><ListMusic size={19} /></button>
          <RepeatRange key={`${key}:${!!player.loop_range}`} player={player} loop={loop} onError={onError} />
        </div>
        <Progress key={track && `${track.source}:${track.id}`} player={player} control={control} />
      </div>
      <div className="dock-right">
          <button className={`icon-btn ${remaining !== null ? "active" : ""}`} title={sleepLabel} aria-expanded={panel === "timer"} onClick={() => setPanel("timer")}><Timer size={17} /></button>
          {!direct && <button className={`icon-btn ${preset !== "original" ? "active" : ""}`} title={menus.sound} aria-label={menus.sound} aria-expanded={panel === "sound"} onClick={() => setPanel("sound")}>
            <SlidersHorizontal size={17} />
          </button>}
          <button className="sq-badge-btn" disabled={!quality} title="播放音质" aria-expanded={panel === "quality"} onClick={() => setPanel("quality")}>
            {current ? (player.quality ? qualities[player.quality] : player.format?.toUpperCase() || "音质") : quality ? qualities[quality] : "音质"}
          </button>
          <button className={`lyric-word-btn ${lyricsOpen ? "active" : ""}`} title="歌词 (Ctrl+L)" aria-pressed={lyricsOpen} onClick={toggleLyrics}>词</button>
        <DesktopLyricsButton onError={onError} />
        <div className="vol-wrap">
          <button className="icon-btn" title={player.volume ? "静音" : direct ? "取消静音（全电平输出）" : "取消静音"}
            onClick={() => control("mute")}>{player.volume ? <Volume2 size={17} /> : <VolumeX size={17} />}</button>
          {direct ? <span className="direct-level" role="status" title="直通时请用硬件调节音量">{player.volume ? "直通 · 全电平" : "直通 · 静音"}</span> :
            <input aria-label="音量" aria-valuetext={`${Math.round(player.volume * 100)}%`} title={`音量 ${Math.round(player.volume * 100)}%`} className="qq-range" type="range" min={0} max={1} step={0.01}
              value={player.volume} style={{ "--filled": `${player.volume * 100}%` } as React.CSSProperties} onChange={e => control("volume", Number(e.target.value))} />}
        </div>
      </div>
      {panel && <>
        <div className="dismiss-layer" onClick={() => setPanel(null)} />
        <section className={`player-menu ${panel}`} aria-label={menus[panel]}>
          <div className="menu-heading"><strong>{menus[panel]}</strong><button className="icon-btn" title="关闭" onClick={() => setPanel(null)}><X size={15} /></button></div>
          {current && (panel === "quality" || panel === "source") && <p>{[source, player.quality && qualities[player.quality], specs].filter(Boolean).join(" · ") || "音频参数未知"}</p>}
          {panel === "quality" && player.output?.format && <p style={{ overflowWrap: "anywhere" }}>
            {outputLabel(player.output, player.format)}
            {player.output.usingFallback && "（备用输出）"}
          </p>}
          {panel === "timer" ? <>
            {remaining !== null && <div className="timer-state tabular">{sleepLabel}<button className="link-btn" onClick={() => setTimer(null)}>取消定时</button></div>}
            <button className="menu-item" disabled={!current || loading} aria-pressed={remaining === 0} onClick={() => setTimer(0)}>播完本首暂停{remaining === 0 && <Check size={15} />}</button>
            <div className="sound-options">
              {[15, 30, 45, 60].map(m => <button key={m} onClick={() => setTimer(m * 60)}>{m} 分钟</button>)}
            </div>
            <p>到时暂停播放，保留队列和进度。</p>
          </> : panel === "sound" ? <>
            <div className="sound-options">
              {Object.entries(presets).map(([id, label]) => <button key={id} aria-pressed={id === preset}
                onClick={() => api.setEffect(id).then(() => setPreset(id)).catch(e => onError(String(e)))}>{label}</button>)}
            </div>
          </> : panel === "quality" ? <>
            {(Object.keys(qualities) as Quality[]).map(id => <button key={id} className="menu-item" disabled={loading} aria-pressed={id === quality} onClick={() => {
              setPanel(null); changeQuality(id);
            }}><span>{qualities[id]}</span>{id === quality && <Check size={16} />}</button>)}
            <p>这是全局首选音质。在「音源管理」单独设置的平台优先使用自己的音质。本地和网盘播放原文件。</p>
          </> : candidates === null ? <p>正在匹配同一版本…</p> : candidates.length === 0 ? <p>未找到其他版本，可在搜索页选择平台。</p> : <>
            {candidates.map(t => <button className="menu-item" key={`${t.source}:${t.id}`} onClick={() => { setPanel(null); switchSource(t); }}>
              <span className="truncate">{SOURCE_LABELS[t.source] || t.source} · {t.title}</span>{t.source === player.active_source && <Check size={16} />}
            </button>)}
            <p>{current && standalone(current.source) ? "此内容仅使用原平台音频，不自动换源。" : "优先尝试所选音源，成功后记住。不可用时自动换源。"}</p>
          </>}
        </section>
      </>}
    </footer>
  );
}
