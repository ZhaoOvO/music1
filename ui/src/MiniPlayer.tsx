import { useEffect, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  AudioLines, ChevronDown, ChevronLeft, ChevronRight, ChevronUp, Heart, Loader2, Maximize2,
  PanelRightClose, Pause, Play, Repeat, Repeat1, Shuffle, SkipBack, SkipForward, Volume2, VolumeX, X,
} from "lucide-react";
import { api } from "./api";
import { DesktopLyricsButton } from "./Lyrics";
import { Cover, Progress } from "./PlayerBar";
import type { MiniStatus } from "./useMiniPlayer";
import { miniChannel } from "./preferences";
import { nativeMenu } from "./ContextMenu";
import { useMiniDock } from "./useMiniDock";
import { useWindowKeydown } from "./ShortcutSettings";
import "./mini.css";

function send(action: string, value?: number) { miniChannel?.postMessage({ action, value }); }

export function MiniPlayer() {
  const [status, setStatus] = useState<MiniStatus | null>(null);
  useEffect(() => {
    const receive = (e: MessageEvent<MiniStatus | null>) => setStatus(e.data);
    miniChannel?.addEventListener("message", receive);
    send("ready");
    return () => miniChannel?.removeEventListener("message", receive);
  }, []);
  return status && <MiniContent status={status} />;
}

function MiniContent({ status }: { status: MiniStatus }) {
  const { track, playing, loading, queued, liked, volume, play_mode } = status;
  const [error, setError] = useState("");
  const dock = useMiniDock(setError);
  const lastVolume = useRef(0.85);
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
      else if (e.key === "Escape") dock.tab ? dock.expand() : close();
      else if (e.ctrlKey && key === "d" && track && !loading) send("like");
      else if (e.ctrlKey && key === "arrowleft") send("prev");
      else if (e.ctrlKey && key === "arrowright") send("next");
      else if (e.ctrlKey && (key === "arrowup" || key === "arrowdown")) send("volume", Math.max(0, Math.min(1.2, volume + (key === "arrowup" ? 0.05 : -0.05))));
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
    onWheel={e => { if (e.deltaY) send("volume", Math.max(0, Math.min(1.2, volume - Math.sign(e.deltaY) * 0.05))); }}
    onPointerEnter={dock.cancel} onPointerLeave={dock.schedule} onBlur={dock.schedule}>
    <div className="mini-body" data-tauri-drag-region>
      <div className="mini-disc" data-tauri-drag-region title="拖动封面移动窗口">
        <Cover className="mini-art" src={track?.cover_url || "/music1.svg"} size={32} />
      </div>
      <div className="mini-caption" data-tauri-drag-region>
        <strong className="truncate">{track?.title || "Music1"}</strong>
        <span className="truncate">{loading ? "正在获取音频…" : track ? track.artist || "未知歌手" : "打开主窗口选歌"}</span>
      </div>
      <div className="mini-buttons">
        <div className="mini-tools" data-tauri-drag-region>
          <strong className="truncate" data-tauri-drag-region title={track?.title}>{track?.title || "Music1"}</strong>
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
          <button className="icon-btn" title={volume ? "静音" : "取消静音"} onClick={() => {
            if (volume) lastVolume.current = volume;
            send("volume", volume ? 0 : lastVolume.current);
          }}>{volume ? <Volume2 size={16} /> : <VolumeX size={16} />}</button>
          <DesktopLyricsButton onError={setError} />
        </div>
      </div>
      <Progress key={track?.title} player={status} control={send} />
      {error && <button className="mini-error" role="alert" title={error} onClick={() => setError("")}>{error}</button>}
    </div>
  </main>;
}
