import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  AudioLines, ChevronDown, ChevronLeft, ChevronRight, ChevronUp, CircleEllipsis, Heart, ListMusic, Loader2, Maximize2,
  PanelRightClose, Pause, Play, Repeat, Repeat1, Shuffle, SkipBack, SkipForward, Volume2, VolumeX, X,
} from "lucide-react";
import { api } from "./api";
import { useLyricClock } from "./Lyrics";
import { TimedText } from "./LyricStyle";
import { lyricWords } from "./lyricTiming";
import { Cover, Progress } from "./PlayerBar";
import type { MiniLyrics, MiniRow, MiniStatus } from "./useMiniPlayer";
import { miniChannel, usePreference } from "./preferences";
import { nativeMenu } from "./ContextMenu";
import { useMiniDock } from "./useMiniDock";
import { useWindowKeydown } from "./ShortcutSettings";
import "./mini.css";

function send(action: string, value?: number, key?: string) { miniChannel?.postMessage({ action, value, key }); }

const noLyrics: MiniLyrics = { key: "", lines: [] };

export function MiniPlayer() {
  const [status, setStatus] = useState<MiniStatus | null>(null);
  const [sheet, setSheet] = useState(noLyrics);
  const [queue, setQueue] = useState<MiniRow[]>([]);
  useEffect(() => {
    const receive = ({ data }: MessageEvent<MiniStatus | MiniLyrics | { queue: MiniRow[] } | null>) => {
      if (data && "lines" in data) setSheet(data);
      else if (data && "queue" in data) setQueue(data.queue);
      else {
        setStatus(data);
        if (!data) { setSheet(noLyrics); setQueue([]); }
      }
    };
    miniChannel?.addEventListener("message", receive);
    send("ready");
    return () => miniChannel?.removeEventListener("message", receive);
  }, []);
  return status && <MiniContent status={status} sheet={status.track?.key === sheet.key ? sheet : noLyrics} queue={queue} />;
}

function MiniLyric({ status, sheet }: { status: MiniStatus; sheet: MiniLyrics }) {
  const { active, clock } = useLyricClock(sheet);
  const [karaoke] = usePreference("lyrics.karaoke", 1);
  const line = sheet.lines[Math.max(0, active)];
  const next = sheet.lines[Math.max(0, active) + 1];
  const words = useMemo(() => line && lyricWords(line, next?.ms, status.duration_sec), [line, next, status.duration_sec]);
  return <strong>{words
    ? <TimedText clock={clock} words={words} text={line.text} layout="mini" highlight={!!karaoke} />
    : !status.track ? "Music1" : status.loading ? "正在加载…" : "暂无同步歌词"}</strong>;
}

const MiniQueue = memo(function MiniQueue({ rows, index, playing, loading, onError }: {
  rows: MiniRow[]; index: number; playing: boolean; loading: boolean; onError: (s: string) => void;
}) {
  const current = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => { current.current?.scrollIntoView({ block: "center" }); }, [index, rows.length]);
  return <section className="mini-queue" aria-label="播放列表">
    {!rows.length && <p>播放列表为空</p>}
    {rows.map(({ key, title, artist, liked }, i) => {
      const active = i === index;
      const pause = active && playing;
      const label = [title, artist].filter(Boolean).join(" - ");
      const play = () => send("play", i, key);
      const like = () => send("like", i, key);
      const menu = (e: React.MouseEvent) => nativeMenu(e, [
        { text: pause ? "暂停" : "播放", enabled: !loading, action: play },
        { text: liked ? "取消喜欢" : "喜欢", enabled: !loading, action: like },
        { text: "移出队列", enabled: !active && !loading, action: () => send("remove", i, key) },
      ]).catch(e => onError(String(e)));
      return <div className="mini-row" key={`${key}:${i}`} aria-current={active || undefined} ref={active ? current : null} onContextMenu={menu}>
        <button className="truncate" title={label} disabled={loading} onClick={play}>
          {active && <AudioLines size={14} />}{label}
        </button>
        <button className="icon-btn" title={pause ? "暂停" : "播放"} onClick={play} disabled={loading}>{pause ? <Pause size={15} /> : <Play size={15} />}</button>
        <button className={`heart-btn${liked ? " liked" : ""}`} title={liked ? "取消喜欢" : "喜欢"} disabled={loading} onClick={like}><Heart size={15} fill={liked ? "currentColor" : "none"} /></button>
        <button className="icon-btn" title="更多操作" onClick={menu}><CircleEllipsis size={16} /></button>
      </div>;
    })}
  </section>;
});

function MiniContent({ status, sheet, queue }: { status: MiniStatus; sheet: MiniLyrics; queue: MiniRow[] }) {
  const { track, playing, loading, queued, liked, volume, play_mode } = status;
  const [error, setError] = useState("");
  const dock = useMiniDock(setError);
  useEffect(() => { send("queue", Number(dock.queue)); }, [dock.queue]);
  const level = status.direct ? volume ? "直通 · 全电平" : "直通 · 静音" : "";
  const close = () => getCurrentWindow().close().catch(e => setError(String(e)));
  const showMain = () => api.showMain().catch(e => setError(String(e)));
  const Mode = play_mode === "single" ? Repeat1 : play_mode === "shuffle" ? Shuffle : Repeat;
  const mode = { list: "列表循环", single: "单曲循环", shuffle: "随机播放" }[play_mode];
  useEffect(() => { if (status.error) setError(status.error); }, [status.error]);
  useEffect(() => {
    if (!error) return;
    const timer = window.setTimeout(() => setError(""), 6000);
    return () => window.clearTimeout(timer);
  }, [error]);
  useWindowKeydown(e => {
      if (e.repeat || e.isComposing || e.altKey) return;
      const key = e.key.toLowerCase();
      if (e.ctrlKey && key === "m") close();
      else if (e.key === "Escape") dock.tab ? dock.expand() : dock.queue ? dock.toggleQueue() : close();
      else if (e.ctrlKey && key === "d" && track && !loading) send("like");
      else if (e.ctrlKey && key === "arrowleft") send("prev");
      else if (e.ctrlKey && key === "arrowright") send("next");
      else if (e.ctrlKey && (key === "arrowup" || key === "arrowdown")) {
        if (status.direct) setError("直通时请用硬件调节音量");
        else send("volume", Math.max(0, Math.min(1, volume + (key === "arrowup" ? 0.05 : -0.05))));
      }
      else if (e.code === "Space" && !(e.target as HTMLElement).closest("button,input")) track ? send("toggle") : showMain();
      else return;
      e.preventDefault();
  });

  function menu(e: React.MouseEvent) {
    dock.cancel();
    nativeMenu(e, [
      { text: playing ? "暂停" : "播放", enabled: !!track && !loading, action: () => send("toggle") },
      { text: "上一首", enabled: queued, action: () => send("prev") },
      { text: "下一首", enabled: queued, action: () => send("next") },
      { text: liked ? "取消喜欢" : "喜欢", enabled: !!track && !loading, action: () => send("like") },
      { item: "Separator" },
      { text: "显示主窗口", action: showMain },
      { text: dock.tab ? "展开迷你播放器" : "贴边收起", action: dock.tab ? dock.expand : dock.collapse },
      { text: "关闭小窗", action: close },
    ]).catch(e => setError(String(e))).finally(dock.schedule);
  }
  if (dock.tab) {
    const Arrow = { left: ChevronRight, right: ChevronLeft, top: ChevronDown, bottom: ChevronUp }[dock.tab];
    return <button className={`mini-tab ${dock.tab}`} title="展开迷你播放器" onPointerEnter={dock.expand} onClick={dock.expand} onContextMenu={menu}>
      <AudioLines size={16} /><Arrow size={14} />
    </button>;
  }
  return <main className="mini-player" aria-label="迷你播放器" onContextMenu={menu}
    onPointerEnter={dock.cancel} onPointerLeave={dock.schedule} onBlur={dock.schedule}>
    <div className="mini-body" data-tauri-drag-region
      onWheel={e => { if (!status.direct && e.deltaY) send("volume", Math.max(0, Math.min(1, volume - Math.sign(e.deltaY) * 0.05))); }}>
      <button className="mini-disc" title="双击封面显示主窗口，拖动可移动小窗" aria-label="显示主窗口"
        onDoubleClick={showMain} onClick={e => { if (e.detail === 0) showMain(); }}
        draggable onDragStart={e => {
          e.preventDefault();
          getCurrentWindow().startDragging().catch(e => setError(String(e)));
        }}>
        <Cover className="mini-art" src={track?.cover_url || "/music1.svg"} size={32} />
      </button>
      <div className="mini-caption" data-tauri-drag-region>
        <MiniLyric status={status} sheet={sheet} />
        <span className="truncate">{level || (loading ? "正在获取音频…" : track ? track.artist || "未知歌手" : "打开主窗口选歌")}</span>
      </div>
      <div className="mini-buttons">
        <div className="mini-tools" data-tauri-drag-region>
          <strong className="truncate" data-tauri-drag-region title={track?.title}>{level && `${level} · `}{track?.title || "Music1"}</strong>
          <button className="icon-btn" title="贴边收起" onClick={dock.collapse}><PanelRightClose size={15} /></button>
          <button className="icon-btn" title="显示主窗口" onClick={showMain}><Maximize2 size={14} /></button>
          <button className="icon-btn close" title="关闭小窗并显示主窗口" onClick={close}><X size={16} /></button>
        </div>
        <div className="mini-transport">
          <button className={`heart-btn${liked ? " liked" : ""}`} title={liked ? "取消喜欢" : "喜欢"} disabled={!track || loading} onClick={() => send("like")}><Heart size={16} fill={liked ? "currentColor" : "none"} /></button>
          <button className="icon-btn" title={`${mode}，点击切换`} onClick={() => send("mode")}><Mode size={16} /></button>
          <button className="icon-btn" title="上一首" disabled={!queued} onClick={() => send("prev")}><SkipBack size={17} fill="currentColor" /></button>
          <button className="dock-play-btn" title={loading ? "正在加载" : !track ? "打开主窗口选歌" : playing ? "暂停" : "播放"} disabled={loading} onClick={() => track ? send("toggle") : showMain()}>
            {loading ? <Loader2 size={16} className="spin" /> : playing ? <Pause size={16} fill="currentColor" /> : <Play size={16} fill="currentColor" />}
          </button>
          <button className="icon-btn" title="下一首" disabled={!queued} onClick={() => send("next")}><SkipForward size={17} fill="currentColor" /></button>
          <button className="icon-btn" title={volume ? "静音" : status.direct ? "取消静音（全电平输出）" : "取消静音"}
            onClick={() => send("mute")}>{volume ? <Volume2 size={16} /> : <VolumeX size={16} />}</button>
          <button className={`icon-btn${dock.queue ? " active" : ""}`} title={dock.queue ? "收起播放列表" : "播放列表"}
            aria-expanded={dock.queue} onClick={dock.toggleQueue}><ListMusic size={17} /></button>
        </div>
      </div>
      <Progress key={track?.title} player={status} control={send} />
      {error && <button className="mini-error" role="alert" title={error} onClick={() => setError("")}>{error}</button>}
    </div>
    {dock.queue && <MiniQueue rows={queue} index={status.queue_index} playing={playing} loading={loading} onError={setError} />}
  </main>;
}
